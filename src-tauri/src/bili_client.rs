use std::{
    collections::HashSet,
    sync::Arc,
    time::{Duration, Instant},
};

use base64::{Engine, engine::general_purpose};
use bytes::Bytes;
use eyre::{OptionExt, WrapErr, eyre};
use parking_lot::RwLock;
use prost::Message;
use reqwest::StatusCode;
use reqwest_middleware::ClientWithMiddleware;
use reqwest_retry::{
    DefaultRetryableStrategy, Jitter, RetryTransientMiddleware, Retryable, RetryableStrategy,
    policies::ExponentialBackoff,
};
use serde::{Deserialize, Serialize};
use serde_json::json;
use tauri::{
    AppHandle,
    http::{HeaderMap, HeaderValue},
};
use tokio::{sync::Semaphore, task::JoinSet};
use tracing::{Instrument, instrument};

use crate::{
    config::ProxyMode,
    extensions::{AppHandleExt, EyreReportToMessage},
    protobuf::DmSegMobileReply,
    types::{
        bangumi_follow_info::BangumiFollowInfo, bangumi_info::BangumiInfo,
        bangumi_media_url::BangumiMediaUrl, bangumi_media_url_v2::BangumiMediaUrlV2,
        cheese_info::CheeseInfo, cheese_media_url::CheeseMediaUrl, fav_folders::FavFolders,
        fav_info::FavInfo, get_bangumi_follow_info_params::GetBangumiFollowInfoParams,
        get_bangumi_info_params::GetBangumiInfoParams, get_cheese_info_params::GetCheeseInfoParams,
        get_fav_info_params::GetFavInfoParams, get_history_info_params::GetHistoryInfoParams,
        get_normal_info_params::GetNormalInfoParams,
        get_user_video_info_params::GetUserVideoInfoParams, history_info::HistoryInfo,
        normal_info::NormalInfo, normal_media_url::NormalMediaUrl, player_info::PlayerInfo,
        qrcode_data::QrcodeData, qrcode_status::QrcodeStatus, skip_segments::SkipSegments,
        subtitle::Subtitle, tags::Tags, user_info::UserInfo, user_video_info::UserVideoInfo,
        watch_later_info::WatchLaterInfo,
    },
};

const USER_AGENT: &str = "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/136.0.0.0 Safari/537.36";
const REFERRER: &str = "https://www.bilibili.com/";
const API_CONCURRENCY_LIMIT: usize = 4;
const DANMAKU_SEG_CONCURRENCY: usize = 6;
const CONTENT_LENGTH_PROBE_BATCH_SIZE: usize = 3;

const BAD_UPOS_HOSTS: &[&str] = &[
    "upos-sz-mirrorhw.bilivideo.com",
    "upos-sz-mirrorhwo1.bilivideo.com",
    "upos-sz-estghw.bilivideo.com",
];

const HEALTHY_UPOS_MIRRORS: &[&str] = &[
    "upos-sz-mirrorhwb.bilivideo.com",
    "upos-sz-estgcos.bilivideo.com",
    "upos-sz-mirrorcosb.bilivideo.com",
    "upos-sz-estgoss.bilivideo.com",
    "upos-sz-mirroralib.bilivideo.com",
];

#[derive(Debug)]
pub struct MediaStatusError(pub StatusCode);

impl std::fmt::Display for MediaStatusError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "预料之外的状态码({})", self.0)
    }
}

impl std::error::Error for MediaStatusError {}

#[derive(Debug, Clone)]
pub struct ProbedMediaUrls {
    pub primary_url: String,
    pub backup_urls: Vec<String>,
    pub content_length: u64,
}

pub struct BiliClient {
    pub app: AppHandle,
    pub api_client: RwLock<ClientWithMiddleware>,
    pub media_client: RwLock<ClientWithMiddleware>,
    pub content_length_client: RwLock<ClientWithMiddleware>,
    pub wbi_keys_cache: Arc<tokio::sync::RwLock<Option<(String, String, Instant)>>>,
    pub api_sem: Arc<Semaphore>,
    pub danmaku_sem: Arc<Semaphore>,
}

impl BiliClient {
    pub fn new(app: AppHandle) -> Self {
        let api_client = create_api_client(&app);
        let api_client = RwLock::new(api_client);

        let media_client = create_media_client(&app);
        let media_client = RwLock::new(media_client);

        let content_length_client = create_content_length_client(&app);
        let content_length_client = RwLock::new(content_length_client);

        Self {
            app,
            api_client,
            media_client,
            content_length_client,
            wbi_keys_cache: Arc::new(tokio::sync::RwLock::new(None)),
            api_sem: Arc::new(Semaphore::new(API_CONCURRENCY_LIMIT)),
            danmaku_sem: Arc::new(Semaphore::new(DANMAKU_SEG_CONCURRENCY)),
        }
    }

    pub fn reload_client(&self) {
        let api_client = create_api_client(&self.app);
        *self.api_client.write() = api_client;
        let media_client = create_media_client(&self.app);
        *self.media_client.write() = media_client;
        let content_length_client = create_content_length_client(&self.app);
        *self.content_length_client.write() = content_length_client;
        if let Ok(mut cache) = self.wbi_keys_cache.try_write() {
            *cache = None;
        } else {
            let cache = Arc::clone(&self.wbi_keys_cache);
            tauri::async_runtime::spawn(async move {
                *cache.write().await = None;
            });
        }
    }

    #[instrument(level = "error", skip_all)]
    pub async fn generate_qrcode(&self) -> eyre::Result<QrcodeData> {
        // 发送生成二维码请求
        let request = self
            .api_client
            .read()
            .get("https://passport.bilibili.com/x/passport-login/web/qrcode/generate");
        let http_resp = request.send().await?;
        // 检查http响应状态码
        let status = http_resp.status();
        let body = http_resp.text().await?;
        if status != StatusCode::OK {
            return Err(eyre!("预料之外的状态码({status}): {body}"));
        }
        // 尝试将body解析为BiliResp
        let bili_resp: BiliResp =
            serde_json::from_str(&body).wrap_err(format!("将body解析为BiliResp失败: {body}"))?;
        // 检查BiliResp的code字段
        if bili_resp.code != 0 {
            return Err(eyre!("预料之外的code: {bili_resp:?}"));
        }
        // 检查BiliResp的data是否存在
        let Some(data) = bili_resp.data else {
            return Err(eyre!("BiliResp中不存在data字段: {bili_resp:?}"));
        };
        // 尝试将data解析为二维码数据
        let data_str = data.to_string();
        let qrcode_data: QrcodeData = serde_json::from_str(&data_str)
            .wrap_err(format!("将data解析为QrcodeData失败: {data_str}"))?;

        Ok(qrcode_data)
    }

    #[instrument(level = "error", skip_all)]
    pub async fn get_qrcode_status(&self, qrcode_key: &str) -> eyre::Result<QrcodeStatus> {
        // 发送获取二维码状态请求
        let params = json!({"qrcode_key": qrcode_key});
        let request = self
            .api_client
            .read()
            .get("https://passport.bilibili.com/x/passport-login/web/qrcode/poll")
            .query(&params);
        let http_resp = request.send().await?;
        // 检查http响应状态码
        let status = http_resp.status();
        // 尝试从headers中拿SESSDATA
        let sessdata = http_resp
            .headers()
            .get_all("set-cookie")
            .iter()
            .filter_map(|header| header.to_str().ok())
            .filter_map(|header| header.split(';').next())
            .filter_map(|cookie| cookie.split_once('='))
            .find_map(|(key, value)| (key.trim() == "SESSDATA").then(|| value.to_owned()));
        let body = http_resp.text().await?;
        if status != StatusCode::OK {
            return Err(eyre!("预料之外的状态码({status}): {body}"));
        }
        // 尝试将body解析为BiliResp
        let bili_resp: BiliResp =
            serde_json::from_str(&body).wrap_err(format!("将body解析为BiliResp失败: {body}"))?;
        // 检查BiliResp的code字段
        if bili_resp.code != 0 {
            return Err(eyre!("预料之外的code: {bili_resp:?}"));
        }
        // 检查BiliResp的data是否存在
        let Some(data) = bili_resp.data else {
            return Err(eyre!("BiliResp中不存在data字段: {bili_resp:?}"));
        };
        // 尝试将data解析为二维码状态
        let data_str = data.to_string();
        let mut qrcode_status: QrcodeStatus = serde_json::from_str(&data_str)
            .wrap_err(format!("将data解析为QrcodeStatus失败: {data_str}"))?;
        if ![0, 86101, 86090, 86038].contains(&qrcode_status.code) {
            return Err(eyre!("预料之外的二维码code: {qrcode_status:?}"));
        }
        if qrcode_status.code == 0 {
            qrcode_status.sessdata = sessdata.ok_or_eyre("扫码成功，但没有解析到SESSDATA")?;
        }
        Ok(qrcode_status)
    }

    #[instrument(level = "error", skip_all)]
    pub async fn get_user_info(&self, sessdata: &str) -> eyre::Result<UserInfo> {
        // 发送获取用户信息的请求
        let request = self
            .api_client
            .read()
            .get("https://api.bilibili.com/x/web-interface/nav")
            .header("cookie", format!("SESSDATA={}", encode_sessdata(sessdata)));
        let http_resp = request.send().await?;
        // 检查http响应状态码
        let status = http_resp.status();
        let body = http_resp.text().await?;
        if status != StatusCode::OK {
            return Err(eyre!("预料之外的状态码({status}): {body}"));
        }
        // 尝试将body解析为BiliResp
        let bili_resp: BiliResp =
            serde_json::from_str(&body).wrap_err(format!("将body解析为BiliResp失败: {body}"))?;
        // 检查BiliResp的code字段
        if bili_resp.code == -101 {
            return Err(eyre!("cookie错误或已过期，请重新登录: {bili_resp:?}"));
        } else if bili_resp.code != 0 {
            return Err(eyre!("预料之外的code: {bili_resp:?}"));
        }
        // 检查BiliResp的data是否存在
        let Some(data) = bili_resp.data else {
            return Err(eyre!("BiliResp中不存在data字段: {bili_resp:?}"));
        };
        // 尝试将data解析为UserInfo
        let data_str = data.to_string();
        let user_info: UserInfo = serde_json::from_str(&data_str)
            .wrap_err(format!("将data解析为UserInfo失败: {data_str}"))?;

        Ok(user_info)
    }

    #[instrument(level = "error", skip_all, fields(bvid = params.get_bvid(), aid = params.get_aid()))]
    pub async fn get_normal_info(&self, params: GetNormalInfoParams) -> eyre::Result<NormalInfo> {
        use GetNormalInfoParams::{Aid, Bvid};
        let mut params: Vec<(&str, String)> = match params {
            Bvid(bvid) => vec![("bvid", bvid)],
            Aid(aid) => vec![("aid", aid.to_string())],
        };
        self.try_wbi(&mut params).await;
        let _permit = self.api_sem.acquire().await?;
        // 发送获取普通视频信息的请求（使用 wbi/view 接口避免老接口对 Chrome UA 返回 412）
        let request = self
            .api_client
            .read()
            .get("https://api.bilibili.com/x/web-interface/wbi/view")
            .query(&params)
            .header("cookie", self.get_cookie());
        let http_resp = request.send().await?;
        // 检查http响应状态码
        let status = http_resp.status();
        let body = http_resp.text().await?;
        if status == StatusCode::PRECONDITION_FAILED {
            self.invalidate_wbi_keys_cache().await;
            return Err(eyre!("预料之外的状态码({status}): {body}"));
        }
        if status != StatusCode::OK {
            return Err(eyre!("预料之外的状态码({status}): {body}"));
        }
        // 尝试将body解析为BiliResp
        let bili_resp: BiliResp =
            serde_json::from_str(&body).wrap_err(format!("将body解析为BiliResp失败: {body}"))?;
        // 检查BiliResp的code字段
        if matches!(bili_resp.code, -352 | -403) {
            self.invalidate_wbi_keys_cache().await;
            return Err(eyre!("预料之外的code: {bili_resp:?}"));
        }
        if bili_resp.code != 0 {
            return Err(eyre!("预料之外的code: {bili_resp:?}"));
        }
        // 检查BiliResp的data是否存在
        let Some(data) = bili_resp.data else {
            return Err(eyre!("BiliResp中不存在data字段: {bili_resp:?}"));
        };
        // 尝试将data解析为NormalInfo
        let data_str = data.to_string();
        let normal_info: NormalInfo = serde_json::from_str(&data_str)
            .wrap_err(format!("将data解析为NormalInfo失败: {data_str}"))?;

        Ok(normal_info)
    }

    #[instrument(level = "error", skip_all, fields(ep_id = params.get_ep_id(), season_id = params.get_season_id()))]
    pub async fn get_bangumi_info(
        &self,
        params: GetBangumiInfoParams,
    ) -> eyre::Result<BangumiInfo> {
        use GetBangumiInfoParams::{EpId, SeasonId};
        let params = match params {
            EpId(ep_id) => json!({"ep_id": ep_id}),
            SeasonId(season_id) => json!({"season_id": season_id}),
        };
        // 发送获取番剧视频信息的请求
        let _permit = self.api_sem.acquire().await?;
        let request = self
            .api_client
            .read()
            .get("https://api.bilibili.com/pgc/view/web/season")
            .query(&params)
            .header("cookie", self.get_cookie());
        let http_resp = request.send().await?;
        // 检查http响应状态码
        let status = http_resp.status();
        let body = http_resp.text().await?;
        if status != StatusCode::OK {
            return Err(eyre!("预料之外的状态码({status}): {body}"));
        }
        // 尝试将body解析为BiliResp
        let bili_resp: BiliResp =
            serde_json::from_str(&body).wrap_err(format!("将body解析为BiliResp失败: {body}"))?;
        // 检查BiliResp的code字段
        if bili_resp.code != 0 {
            return Err(eyre!("预料之外的code: {bili_resp:?}"));
        }
        // 检查BiliResp的data是否存在
        let Some(data) = bili_resp.data else {
            return Err(eyre!("BiliResp中不存在data字段: {bili_resp:?}"));
        };
        // 尝试将data解析为BangumiInfo
        let data_str = data.to_string();
        let bangumi_info: BangumiInfo = serde_json::from_str(&data_str)
            .wrap_err(format!("将data解析为BangumiInfo失败: {data_str}"))?;

        Ok(bangumi_info)
    }

    #[instrument(level = "error", skip_all, fields(ep_id = params.get_ep_id(), season_id = params.get_season_id()))]
    pub async fn get_cheese_info(&self, params: GetCheeseInfoParams) -> eyre::Result<CheeseInfo> {
        use GetCheeseInfoParams::{EpId, SeasonId};
        let params = match params {
            EpId(ep_id) => json!({"ep_id": ep_id}),
            SeasonId(season_id) => json!({"season_id": season_id}),
        };
        // 发送获取课程视频信息的请求
        let _permit = self.api_sem.acquire().await?;
        let request = self
            .api_client
            .read()
            .get("https://api.bilibili.com/pugv/view/web/season")
            .query(&params)
            .header("cookie", self.get_cookie());
        let http_resp = request.send().await?;
        // 检查http响应状态码
        let status = http_resp.status();
        let body = http_resp.text().await?;
        if status != StatusCode::OK {
            return Err(eyre!("预料之外的状态码({status}): {body}"));
        }
        // 尝试将body解析为BiliResp
        let bili_resp: BiliResp =
            serde_json::from_str(&body).wrap_err(format!("将body解析为BiliResp失败: {body}"))?;
        // 检查BiliResp的code字段
        if bili_resp.code != 0 {
            return Err(eyre!("预料之外的code: {bili_resp:?}"));
        }
        // 检查BiliResp的data是否存在
        let Some(data) = bili_resp.data else {
            return Err(eyre!("BiliResp中不存在data字段: {bili_resp:?}"));
        };
        // 尝试将data解析为CheeseInfo
        let data_str = data.to_string();
        let cheese_info: CheeseInfo = serde_json::from_str(&data_str)
            .wrap_err(format!("将data解析为CheeseInfo失败: {data_str}"))?;

        Ok(cheese_info)
    }

    #[instrument(level = "error", skip_all)]
    pub async fn get_user_video_info(
        &self,
        params: GetUserVideoInfoParams,
    ) -> eyre::Result<UserVideoInfo> {
        const DM_IMG_INTER: &str = r#"{"ds":[],"wh":[0,0,0],"of":[0,0,0]}"#;

        fn random_base64() -> String {
            let random_bytes: Vec<u8> = (0..48).map(|_| rand::random_range(32..=127)).collect();

            general_purpose::STANDARD.encode(&random_bytes)
        }

        let mut dm_img_str = random_base64();
        dm_img_str.truncate(dm_img_str.len() - 2);

        let mut dm_cover_img_str = random_base64();
        dm_cover_img_str.truncate(dm_cover_img_str.len() - 2);

        let mut params: Vec<(&str, String)> = vec![
            ("pn", params.pn.to_string()),
            ("ps", "42".to_string()),
            ("mid", params.mid.to_string()),
            ("dm_img_list", "[]".to_string()),
            ("dm_img_str", dm_img_str),
            ("dm_cover_img_str", dm_cover_img_str),
            ("dm_img_inter", DM_IMG_INTER.to_string()),
        ];
        self.wbi(&mut params).await?;
        let _permit = self.api_sem.acquire().await?;

        let request = self
            .api_client
            .read()
            .get("https://api.bilibili.com/x/space/wbi/arc/search")
            .query(&params)
            // 不带DedeUserID会随机触发412错误
            .header("cookie", format!("DedeUserID=1; {}", self.get_cookie()));
        let http_resp = request.send().await?;
        // 检查http响应状态码
        let status = http_resp.status();
        let body = http_resp.text().await?;
        if status == StatusCode::PRECONDITION_FAILED {
            self.invalidate_wbi_keys_cache().await;
            return Err(eyre!("预料之外的状态码({status}): {body}"));
        }
        if status != StatusCode::OK {
            return Err(eyre!("预料之外的状态码({status}): {body}"));
        }
        // 尝试将body解析为BiliResp
        let bili_resp: BiliResp =
            serde_json::from_str(&body).wrap_err(format!("将body解析为BiliResp失败: {body}"))?;
        // 检查BiliResp的code字段
        if matches!(bili_resp.code, -352 | -403) {
            self.invalidate_wbi_keys_cache().await;
            return Err(eyre!("预料之外的code: {bili_resp:?}"));
        }
        if bili_resp.code != 0 {
            return Err(eyre!("预料之外的code: {bili_resp:?}"));
        }
        // 检查BiliResp的data是否存在
        let Some(data) = bili_resp.data else {
            return Err(eyre!("BiliResp中不存在data字段: {bili_resp:?}"));
        };
        // 尝试将data解析为UserVideoInfo
        let data_str = data.to_string();
        let user_video_info: UserVideoInfo = serde_json::from_str(&data_str)
            .wrap_err(format!("将data解析为UserVideoInfo失败: {data_str}"))?;

        Ok(user_video_info)
    }

    #[instrument(level = "error", skip_all, fields(bvid = bvid, cid = cid))]
    pub async fn get_normal_url(&self, bvid: &str, cid: i64) -> eyre::Result<NormalMediaUrl> {
        let mut params: Vec<(&str, String)> = vec![
            ("bvid", bvid.to_string()),
            ("cid", cid.to_string()),
            ("qn", "127".to_string()),
            ("fnval", "4048".to_string()),
            ("fourk", "1".to_string()),
        ];
        self.try_wbi(&mut params).await;
        let _permit = self.api_sem.acquire().await?;
        // 发送获取普通url的请求
        let request = self
            .api_client
            .read()
            .get("https://api.bilibili.com/x/player/wbi/playurl")
            .query(&params)
            .header("cookie", self.get_cookie());
        let http_resp = request.send().await?;
        // 检查http响应状态码
        let status = http_resp.status();
        let body = http_resp.text().await?;
        if status == StatusCode::PRECONDITION_FAILED {
            self.invalidate_wbi_keys_cache().await;
            return Err(eyre!("预料之外的状态码({status}): {body}"));
        }
        if status != StatusCode::OK {
            return Err(eyre!("预料之外的状态码({status}): {body}"));
        }
        // 尝试将body解析为BiliResp
        let bili_resp: BiliResp =
            serde_json::from_str(&body).wrap_err(format!("将body解析为BiliResp失败: {body}"))?;
        // 检查BiliResp的code字段
        if matches!(bili_resp.code, -352 | -403) {
            self.invalidate_wbi_keys_cache().await;
            return Err(eyre!("预料之外的code: {bili_resp:?}"));
        }
        if bili_resp.code != 0 {
            return Err(eyre!("预料之外的code: {bili_resp:?}"));
        }
        // 检查BiliResp的data是否存在
        let Some(data) = bili_resp.data else {
            return Err(eyre!("BiliResp中不存在data字段: {bili_resp:?}"));
        };
        // 尝试将data解析为NormalMediaUrl
        let data_str = data.to_string();
        let media_url: NormalMediaUrl = serde_json::from_str(&data_str)
            .wrap_err(format!("将data解析为NormalMediaUrl失败: {data_str}"))?;

        Ok(media_url)
    }

    #[instrument(level = "error", skip_all, fields(cid = cid))]
    pub async fn get_bangumi_url(&self, cid: i64) -> eyre::Result<BangumiMediaUrl> {
        let media_url_v2 = self.get_bangumi_url_v2(cid).await?;
        if media_url_v2.video_info.is_drm {
            self.get_bangumi_url_v1(cid).await
        } else {
            Ok(media_url_v2.video_info)
        }
    }

    #[instrument(level = "error", skip_all, fields(cid = cid))]
    async fn get_bangumi_url_v1(&self, cid: i64) -> eyre::Result<BangumiMediaUrl> {
        let params = json!({
            "cid": cid,
            "qn": 127,
            "fnval": 4048,
            "fourk": 1,
            "drm_tech_type": 2,
        });
        // 发送获取番剧url的请求
        let _permit = self.api_sem.acquire().await?;
        let request = self
            .api_client
            .read()
            .get("https://api.bilibili.com/pgc/player/web/playurl")
            .query(&params)
            .header("cookie", self.get_cookie());
        let http_resp = request.send().await?;
        // 检查http响应状态码
        let status = http_resp.status();
        let body = http_resp.text().await?;
        if status != StatusCode::OK {
            return Err(eyre!("预料之外的状态码({status}): {body}"));
        }
        // 尝试将body解析为BiliResp
        let bili_resp: BiliResp =
            serde_json::from_str(&body).wrap_err(format!("将body解析为BiliResp失败: {body}"))?;
        // 检查BiliResp的code字段
        if bili_resp.code == -10403 {
            return Err(eyre!("地区限制，请使用代理或切换线路后重试: {bili_resp:?}"));
        } else if bili_resp.code != 0 {
            return Err(eyre!("预料之外的code: {bili_resp:?}"));
        }
        // 检查BiliResp的data是否存在
        let Some(data) = bili_resp.data else {
            return Err(eyre!("BiliResp中不存在data字段: {bili_resp:?}"));
        };
        // 尝试将data解析为BangumiMediaUrl
        let data_str = data.to_string();
        let media_url: BangumiMediaUrl = serde_json::from_str(&data_str)
            .wrap_err(format!("将data解析为BangumiMediaUrl失败: {data_str}"))?;

        Ok(media_url)
    }

    #[instrument(level = "error", skip_all, fields(cid = cid))]
    async fn get_bangumi_url_v2(&self, cid: i64) -> eyre::Result<BangumiMediaUrlV2> {
        let params = json!({
            "cid": cid,
            "qn": 127,
            "fnval": 4048,
            "fourk": 1,
            "drm_tech_type": 2,
            "from_client": "BROWSER",
        });
        // 发送获取番剧url的请求
        let _permit = self.api_sem.acquire().await?;
        let request = self
            .api_client
            .read()
            .get("https://api.bilibili.com/pgc/player/web/v2/playurl")
            .query(&params)
            .header("cookie", self.get_cookie());
        let http_resp = request.send().await?;
        // 检查http响应状态码
        let status = http_resp.status();
        let body = http_resp.text().await?;
        if status != StatusCode::OK {
            return Err(eyre!("预料之外的状态码({status}): {body}"));
        }
        // 尝试将body解析为BiliResp
        let bili_resp: BiliResp =
            serde_json::from_str(&body).wrap_err(format!("将body解析为BiliResp失败: {body}"))?;
        // 检查BiliResp的code字段
        if bili_resp.code == -10403 {
            return Err(eyre!("地区限制，请使用代理或切换线路后重试: {bili_resp:?}"));
        } else if bili_resp.code != 0 {
            return Err(eyre!("预料之外的code: {bili_resp:?}"));
        }
        // 检查BiliResp的data是否存在
        let Some(data) = bili_resp.data else {
            return Err(eyre!("BiliResp中不存在data字段: {bili_resp:?}"));
        };
        // 尝试将data解析为BangumiMediaUrlV2
        let data_str = data.to_string();
        let media_url: BangumiMediaUrlV2 = serde_json::from_str(&data_str)
            .wrap_err(format!("将data解析为BangumiMediaUrlV2失败: {data_str}"))?;

        Ok(media_url)
    }

    #[instrument(level = "error", skip_all, fields(ep_id = ep_id))]
    pub async fn get_cheese_url(&self, ep_id: i64) -> eyre::Result<CheeseMediaUrl> {
        let params = json!({
            "ep_id": ep_id,
            "qn": 127,
            "fnval": 4048,
            "fourk": 1,
            "drm_tech_type": 2,
        });
        // 发送获取课程url的请求
        let _permit = self.api_sem.acquire().await?;
        let request = self
            .api_client
            .read()
            .get("https://api.bilibili.com/pugv/player/web/playurl")
            .query(&params)
            .header("cookie", self.get_cookie());
        let http_resp = request.send().await?;
        // 检查http响应状态码
        let status = http_resp.status();
        let body = http_resp.text().await?;
        if status != StatusCode::OK {
            return Err(eyre!("预料之外的状态码({status}): {body}"));
        }
        // 尝试将body解析为BiliResp
        let bili_resp: BiliResp =
            serde_json::from_str(&body).wrap_err(format!("将body解析为BiliResp失败: {body}"))?;
        // 检查BiliResp的code字段
        if bili_resp.code == -403 {
            return Err(eyre!("没有观看权限，请先购买: {bili_resp:?}"));
        } else if bili_resp.code != 0 {
            return Err(eyre!("预料之外的code: {bili_resp:?}"));
        }
        // 检查BiliResp的data是否存在
        let Some(data) = bili_resp.data else {
            return Err(eyre!("BiliResp中不存在data字段: {bili_resp:?}"));
        };
        // 尝试将data解析为CheeseMediaUrl
        let data_str = data.to_string();
        let media_url: CheeseMediaUrl = serde_json::from_str(&data_str)
            .wrap_err(format!("将data解析为CheeseMediaUrl失败: {data_str}"))?;

        Ok(media_url)
    }

    #[instrument(level = "error", skip_all, fields(aid = aid, cid = cid))]
    pub async fn get_player_info(&self, aid: i64, cid: i64) -> eyre::Result<PlayerInfo> {
        let mut params: Vec<(&str, String)> =
            vec![("aid", aid.to_string()), ("cid", cid.to_string())];
        self.try_wbi(&mut params).await;
        let _permit = self.api_sem.acquire().await?;
        // 发送获取播放器信息的请求
        let request = self
            .api_client
            .read()
            .get("https://api.bilibili.com/x/player/wbi/v2")
            .query(&params)
            .header("cookie", self.get_cookie());
        let http_resp = request.send().await?;
        // 检查http响应状态码
        let status = http_resp.status();
        let body = http_resp.text().await?;
        if status == StatusCode::PRECONDITION_FAILED {
            self.invalidate_wbi_keys_cache().await;
            return Err(eyre!("预料之外的状态码({status}): {body}"));
        }
        if status != StatusCode::OK {
            return Err(eyre!("预料之外的状态码({status}): {body}"));
        }
        // 尝试将body解析为BiliResp
        let bili_resp: BiliResp =
            serde_json::from_str(&body).wrap_err(format!("将body解析为BiliResp失败: {body}"))?;
        // 检查BiliResp的code字段
        if matches!(bili_resp.code, -352 | -403) {
            self.invalidate_wbi_keys_cache().await;
            return Err(eyre!("预料之外的code: {bili_resp:?}"));
        }
        if bili_resp.code != 0 {
            return Err(eyre!("预料之外的code: {bili_resp:?}"));
        }
        // 检查BiliResp的data是否存在
        let Some(data) = bili_resp.data else {
            return Err(eyre!("BiliResp中不存在data字段: {bili_resp:?}"));
        };
        // 尝试将data解析为PlayerInfo
        let data_str = data.to_string();
        let player_info: PlayerInfo = serde_json::from_str(&data_str)
            .wrap_err(format!("将data解析为PlayerInfo失败: {data_str}"))?;

        Ok(player_info)
    }

    #[instrument(level = "error", skip_all)]
    pub async fn get_fav_folders(&self, uid: i64) -> eyre::Result<FavFolders> {
        let params = json!({"up_mid": uid});
        // 发送获取收藏夹信息的请求
        let _permit = self.api_sem.acquire().await?;
        let request = self
            .api_client
            .read()
            .get("https://api.bilibili.com/x/v3/fav/folder/created/list-all")
            .query(&params)
            .header("cookie", self.get_cookie());
        let http_resp = request.send().await?;
        // 检查http响应状态码
        let status = http_resp.status();
        let body = http_resp.text().await?;
        if status != StatusCode::OK {
            return Err(eyre!("预料之外的状态码({status}): {body}"));
        }
        // 尝试将body解析为BiliResp
        let bili_resp: BiliResp =
            serde_json::from_str(&body).wrap_err(format!("将body解析为BiliResp失败: {body}"))?;
        // 检查BiliResp的code字段
        if bili_resp.code != 0 {
            return Err(eyre!("预料之外的code: {bili_resp:?}"));
        }
        // 检查BiliResp的data是否存在
        let Some(data) = bili_resp.data else {
            return Err(eyre!("BiliResp中不存在data字段: {bili_resp:?}"));
        };
        // 尝试将data解析为FavFolders
        let data_str = data.to_string();
        let fav_folders: FavFolders = serde_json::from_str(&data_str)
            .wrap_err(format!("将data解析为FavFolders失败: {data_str}"))?;

        Ok(fav_folders)
    }

    #[instrument(level = "error", skip_all)]
    pub async fn get_fav_info(&self, params: GetFavInfoParams) -> eyre::Result<FavInfo> {
        let params = json!({
            "media_id": params.media_list_id,
            "pn": params.pn,
            "ps": 36,
            "platform": "web",
        });
        // 发送获取收藏夹信息的请求
        let _permit = self.api_sem.acquire().await?;
        let request = self
            .api_client
            .read()
            .get("https://api.bilibili.com/x/v3/fav/resource/list")
            .query(&params)
            .header("cookie", self.get_cookie());
        let http_resp = request.send().await?;
        // 检查http响应状态码
        let status = http_resp.status();
        let body = http_resp.text().await?;
        if status != StatusCode::OK {
            return Err(eyre!("预料之外的状态码({status}): {body}"));
        }
        // 尝试将body解析为BiliResp
        let bili_resp: BiliResp =
            serde_json::from_str(&body).wrap_err(format!("将body解析为BiliResp失败: {body}"))?;
        // 检查BiliResp的code字段
        if bili_resp.code != 0 {
            return Err(eyre!("预料之外的code: {bili_resp:?}"));
        }
        // 检查BiliResp的data是否存在
        let Some(data) = bili_resp.data else {
            return Err(eyre!("BiliResp中不存在data字段: {bili_resp:?}"));
        };
        // 尝试将data解析为FavInfo
        let data_str = data.to_string();
        let fav_info: FavInfo = serde_json::from_str(&data_str)
            .wrap_err(format!("将data解析为FavInfo失败: {data_str}"))?;

        Ok(fav_info)
    }

    #[instrument(level = "error", skip_all)]
    pub async fn get_watch_later_info(&self, page: i32) -> eyre::Result<WatchLaterInfo> {
        // 发送获取稍后观看信息的请求
        let params = json!({"ps": 20, "pn": page});
        let _permit = self.api_sem.acquire().await?;
        let request = self
            .api_client
            .read()
            .get("https://api.bilibili.com/x/v2/history/toview")
            .query(&params)
            .header("cookie", self.get_cookie());
        let http_resp = request.send().await?;
        // 检查http响应状态码
        let status = http_resp.status();
        let body = http_resp.text().await?;
        if status != StatusCode::OK {
            return Err(eyre!("预料之外的状态码({status}): {body}"));
        }
        // 尝试将body解析为BiliResp
        let bili_resp: BiliResp =
            serde_json::from_str(&body).wrap_err(format!("将body解析为BiliResp失败: {body}"))?;
        // 检查BiliResp的code字段
        if bili_resp.code != 0 {
            return Err(eyre!("预料之外的code: {bili_resp:?}"));
        }
        // 检查BiliResp的data是否存在
        let Some(data) = bili_resp.data else {
            return Err(eyre!("BiliResp中不存在data字段: {bili_resp:?}"));
        };
        // 尝试将data解析为WatchLaterInfo
        let data_str = data.to_string();
        let watch_later_info: WatchLaterInfo = serde_json::from_str(&data_str)
            .wrap_err(format!("将data解析为WatchLaterInfo失败: {data_str}"))?;

        Ok(watch_later_info)
    }

    #[instrument(level = "error", skip_all)]
    pub async fn get_bangumi_follow_info(
        &self,
        params: GetBangumiFollowInfoParams,
    ) -> eyre::Result<BangumiFollowInfo> {
        // 发送获取番剧追踪信息的请求
        let params = json!({
            "vmid": params.vmid,
            "type": params.type_field,
            "pn": params.pn,
            "ps": 24,
            "follow_status": params.follow_status,
        });
        let _permit = self.api_sem.acquire().await?;
        let request = self
            .api_client
            .read()
            .get("https://api.bilibili.com/x/space/bangumi/follow/list")
            .query(&params)
            .header("cookie", self.get_cookie());
        let http_resp = request.send().await?;
        // 检查http响应状态码
        let status = http_resp.status();
        let body = http_resp.text().await?;
        if status != StatusCode::OK {
            return Err(eyre!("预料之外的状态码({status}): {body}"));
        }
        // 尝试将body解析为BiliResp
        let bili_resp: BiliResp =
            serde_json::from_str(&body).wrap_err(format!("将body解析为BiliResp失败: {body}"))?;
        // 检查BiliResp的code字段
        if bili_resp.code != 0 {
            return Err(eyre!("预料之外的code: {bili_resp:?}"));
        }
        // 检查BiliResp的data是否存在
        let Some(data) = bili_resp.data else {
            return Err(eyre!("BiliResp中不存在data字段: {bili_resp:?}"));
        };
        // 尝试将data解析为BangumiFollowInfo
        let data_str = data.to_string();
        let bangumi_follow_info: BangumiFollowInfo = serde_json::from_str(&data_str)
            .wrap_err(format!("将data解析为BangumiFollowInfo失败: {data_str}"))?;

        Ok(bangumi_follow_info)
    }

    #[instrument(level = "error", skip_all)]
    pub async fn get_history_info(
        &self,
        params: GetHistoryInfoParams,
    ) -> eyre::Result<HistoryInfo> {
        let device_type: i64 = params.device_type.into();
        let params = json!({
            "pn": params.pn,
            "keyword": params.keyword,
            "business": "archive",
            "add_time_start": params.add_time_start,
            "add_time_end": params.add_time_end,
            "arc_max_duration": params.arc_max_duration,
            "arc_min_duration": params.arc_min_duration,
            "device_type": device_type,
        });
        let _permit = self.api_sem.acquire().await?;
        let request = self
            .api_client
            .read()
            .get("https://api.bilibili.com/x/web-interface/history/search")
            .query(&params)
            .header("cookie", self.get_cookie());
        let http_resp = request.send().await?;
        // 检查http响应状态码
        let status = http_resp.status();
        let body = http_resp.text().await?;
        if status != StatusCode::OK {
            return Err(eyre!("预料之外的状态码({status}): {body}"));
        }
        // 尝试将body解析为BiliResp
        let bili_resp: BiliResp =
            serde_json::from_str(&body).wrap_err(format!("将body解析为BiliResp失败: {body}"))?;
        // 检查BiliResp的code字段
        if bili_resp.code != 0 {
            return Err(eyre!("预料之外的code: {bili_resp:?}"));
        }
        // 检查BiliResp的data是否存在
        let Some(data) = bili_resp.data else {
            return Err(eyre!("BiliResp中不存在data字段: {bili_resp:?}"));
        };
        // 尝试将data解析为HistoryInfo
        let data_str = data.to_string();
        let history_info: HistoryInfo = serde_json::from_str(&data_str)
            .wrap_err(format!("将data解析为HistoryInfo失败: {data_str}"))?;

        Ok(history_info)
    }

    #[instrument(level = "error", skip_all)]
    pub async fn get_media_chunk(
        &self,
        media_url: &str,
        start: u64,
        end: u64,
    ) -> eyre::Result<Bytes> {
        let request = self
            .media_client
            .read()
            .get(media_url)
            .header("range", format!("bytes={start}-{end}"));
        let http_resp = request.send().await?;
        // 检查http响应状态码
        let status = http_resp.status();
        if status != StatusCode::PARTIAL_CONTENT && !(status == StatusCode::OK && start == 0) {
            return Err(eyre::Report::new(MediaStatusError(status)));
        }

        let bytes = http_resp.bytes().await?;
        let expected_len = end
            .checked_sub(start)
            .and_then(|d| d.checked_add(1))
            .ok_or_eyre("分片范围无效")?;
        if bytes.len() as u64 != expected_len {
            return Err(eyre!(
                "分片数据长度不匹配: 期望 {expected_len} 字节，实际 {} 字节",
                bytes.len()
            ));
        }

        Ok(bytes)
    }

    #[instrument(level = "error", skip_all, fields(media_url = media_url))]
    pub async fn get_content_length(&self, media_url: &str) -> eyre::Result<u64> {
        #[instrument(level = "error", skip_all)]
        fn parse_content_length(headers: &HeaderMap) -> eyre::Result<u64> {
            headers
                .get("Content-Length")
                .ok_or_eyre("缺少 Content-Length 响应头")?
                .to_str()
                .wrap_err("Content-Length 响应头无法转换为字符串")?
                .parse::<u64>()
                .wrap_err("Content-Length 响应头无法转换为整数")
        }

        #[instrument(level = "error", skip_all)]
        fn parse_total_from_content_range(headers: &HeaderMap) -> eyre::Result<u64> {
            // Example: "bytes 0-0/12345"
            let content_range = headers
                .get("Content-Range")
                .ok_or_eyre("缺少 Content-Range 响应头")?
                .to_str()
                .wrap_err("Content-Range 响应头无法转换为字符串")?;

            let Some((_, total)) = content_range.split_once('/') else {
                return Err(eyre!("预料之外的 Content-Range 格式: {content_range}"));
            };

            total
                .parse::<u64>()
                .wrap_err("Content-Range 总大小无法转换为整数")
        }

        // 优先用 1 字节 Range GET 探测，既拿总大小又提前验证节点不会返回 403/404
        let request = self
            .content_length_client
            .read()
            .get(media_url)
            .header("range", "bytes=0-0");
        let http_resp = request.send().await?;
        let status = http_resp.status();

        if status == StatusCode::PARTIAL_CONTENT {
            let total = parse_total_from_content_range(http_resp.headers())?;
            let _ = http_resp.bytes().await;
            return Ok(total);
        }

        if status == StatusCode::OK
            && let Ok(content_length) = parse_content_length(http_resp.headers())
        {
            return Ok(content_length);
        }

        if status == StatusCode::FORBIDDEN || status == StatusCode::NOT_FOUND {
            return Err(eyre::Report::new(MediaStatusError(status)));
        }

        // 降级尝试 HEAD 获取 Content-Length
        let request = self.content_length_client.read().head(media_url);
        let http_resp = request.send().await?;
        let status = http_resp.status();
        if status == StatusCode::OK
            && let Ok(content_length) = parse_content_length(http_resp.headers())
        {
            return Ok(content_length);
        }

        Err(eyre::Report::new(MediaStatusError(status)))
    }

    #[instrument(level = "error", skip_all)]
    pub async fn probe_media_urls(&self, urls: Vec<String>) -> Option<ProbedMediaUrls> {
        // 按优先级分批探测（每批最多 3 个），命中可用节点即返回，避免无效并发探测
        for (batch_idx, batch) in urls.chunks(CONTENT_LENGTH_PROBE_BATCH_SIZE).enumerate() {
            let mut results: Vec<(usize, String, u64)> = Vec::new();
            let mut join_set = JoinSet::new();

            for (index, url) in batch.iter().cloned().enumerate() {
                let app = self.app.clone();
                let get_content_length_task = async move {
                    let bili_client = app.get_bili_client();
                    let Ok(content_length) = bili_client.get_content_length(&url).await else {
                        return None;
                    };
                    (content_length > 0).then_some((index, url, content_length))
                };
                join_set.spawn(get_content_length_task.in_current_span());
            }

            while let Some(join_result) = join_set.join_next().await {
                let Ok(Some((index, url, content_length))) = join_result else {
                    continue;
                };

                results.push((index, url, content_length));
            }

            if !results.is_empty() {
                // 保持输入 URL 的优先级顺序，避免慢速 PCDN 因响应更快而排在前面
                results.sort_by_key(|(index, _, _)| *index);
                let mut iter = results.into_iter();
                let (_, primary_url, content_length) = iter.next()?;
                let mut backup_urls: Vec<String> = iter
                    .filter(|(_, _, len)| *len == content_length)
                    .map(|(_, url, _)| url)
                    .collect();

                let rest_start =
                    ((batch_idx + 1) * CONTENT_LENGTH_PROBE_BATCH_SIZE).min(urls.len());
                for url in &urls[rest_start..] {
                    if !is_bad_upos_url(url) && url != &primary_url && !backup_urls.contains(url) {
                        backup_urls.push(url.clone());
                    }
                }

                return Some(ProbedMediaUrls {
                    primary_url,
                    backup_urls,
                    content_length,
                });
            }
        }

        None
    }

    #[instrument(level = "error", skip_all, fields(aid = aid, cid = cid, duration = duration))]
    pub async fn get_danmaku(
        &self,
        aid: i64,
        cid: i64,
        duration: u64,
    ) -> eyre::Result<Vec<DmSegMobileReply>> {
        let client = self.api_client.read().clone();
        // 以6分钟为单位分段
        let segment_count = duration.div_ceil(360).max(1);
        let seg_sem = Arc::clone(&self.danmaku_sem);

        let mut join_set = JoinSet::new();
        for segment_index in 1..=segment_count {
            let client = client.clone();
            let cookie = self.get_cookie();
            let seg_sem = Arc::clone(&seg_sem);

            let segment_span =
                tracing::error_span!("get_danmaku_segment", segment_index = segment_index);
            let segment_task = async move {
                let _permit = seg_sem.acquire().await?;
                // 发送获取分段弹幕的请求
                let params = json!({
                    "type": 1,
                    "oid": cid,
                    "pid": aid,
                    "segment_index": segment_index,
                });
                let http_resp = client
                    .get("https://api.bilibili.com/x/v2/dm/web/seg.so")
                    .query(&params)
                    .header("cookie", cookie)
                    .send()
                    .await?;
                let status = http_resp.status();
                if status != StatusCode::OK {
                    let body = http_resp.text().await?;
                    return Err(eyre!("预料之外的状态码({status}): {body}"));
                }
                let body = http_resp.bytes().await?;
                let reply =
                    DmSegMobileReply::decode(body).wrap_err("将body解析为DmSegMobileReply失败")?;

                Ok((segment_index, reply))
            };
            join_set.spawn(segment_task.instrument(segment_span));
        }

        let mut replies = Vec::new();
        while let Some(join_result) = join_set.join_next().await {
            let Ok(res) = join_result else {
                continue;
            };

            let reply = res?;
            replies.push(reply);
        }

        replies.sort_by_key(|(segment_index, _)| *segment_index);

        Ok(replies.into_iter().map(|(_, reply)| reply).collect())
    }

    #[instrument(level = "error", skip_all, fields(url = url))]
    pub async fn get_subtitle(&self, url: &str) -> eyre::Result<Subtitle> {
        let request = self.api_client.read().get(url);
        let http_resp = request.send().await?;
        let status = http_resp.status();
        let body = http_resp.text().await?;
        if status != StatusCode::OK {
            return Err(eyre!("预料之外的状态码({status}): {body}"));
        }
        // 尝试将body解析为Subtitle
        let subtitle: Subtitle =
            serde_json::from_str(&body).wrap_err(format!("将body解析为Subtitle失败: {body}"))?;

        Ok(subtitle)
    }

    #[instrument(level = "error", skip_all, fields(url = url))]
    pub async fn get_cover_data_and_ext(&self, url: &str) -> eyre::Result<(Bytes, String)> {
        let normalized = crate::utils::normalize_http_url(url).ok_or_eyre("封面URL为空")?;
        let request = self.api_client.read().get(&normalized);
        let http_resp = request.send().await?;
        // 检查http响应状态码
        let status = http_resp.status();
        if status != StatusCode::OK {
            let body = http_resp.text().await?;
            return Err(eyre!("预料之外的状态码({status}): {body}"));
        }

        let ext = http_resp
            .headers()
            .get("Content-Type")
            .and_then(|v| v.to_str().ok())
            .and_then(|ct| ct.split(';').next())
            .map(|mime| mime.trim().to_ascii_lowercase())
            .map_or("jpg", |mime| match mime.as_str() {
                "image/png" => "png",
                "image/webp" => "webp",
                "image/avif" => "avif",
                _ => "jpg",
            });

        let bytes = http_resp.bytes().await?;

        Ok((bytes, ext.to_string()))
    }

    #[instrument(level = "error", skip_all, fields(aid = aid))]
    pub async fn get_tags(&self, aid: i64) -> eyre::Result<Tags> {
        // 发送获取普通视频标签的请求
        let params = json!({"aid": aid});
        let _permit = self.api_sem.acquire().await?;
        let request = self
            .api_client
            .read()
            .get("https://api.bilibili.com/x/web-interface/view/detail/tag")
            .query(&params)
            .header("cookie", self.get_cookie());
        let http_resp = request.send().await?;
        // 检查http响应状态码
        let status = http_resp.status();
        let body = http_resp.text().await?;
        if status != StatusCode::OK {
            return Err(eyre!("预料之外的状态码({status}): {body}"));
        }
        // 尝试将body解析为BiliResp
        let bili_resp: BiliResp =
            serde_json::from_str(&body).wrap_err(format!("将body解析为BiliResp失败: {body}"))?;
        // 检查BiliResp的code字段
        if bili_resp.code != 0 {
            return Err(eyre!("预料之外的code: {bili_resp:?}"));
        }
        // 检查BiliResp的data是否存在
        let Some(data) = bili_resp.data else {
            return Err(eyre!("BiliResp中不存在data字段: {bili_resp:?}"));
        };
        // 尝试将data解析为Tags
        let data_str = data.to_string();
        let tags: Tags = serde_json::from_str(&data_str)
            .wrap_err(format!("将data解析为Tags失败: {data_str}"))?;

        Ok(tags)
    }

    #[instrument(level = "error", skip_all, fields(bvid = bvid, cid = cid))]
    pub async fn get_skip_segments(
        &self,
        bvid: &str,
        cid: Option<i64>,
    ) -> eyre::Result<SkipSegments> {
        // 发送获取跳过片段的请求
        let mut params = json!({
            "videoID": bvid,
            "actionType": "skip",
        });
        if let Some(cid) = cid {
            params["cid"] = cid.into();
        }

        let request = self
            .api_client
            .read()
            .get("https://bsbsb.top/api/skipSegments")
            .query(&params);
        let http_resp = request.send().await?;
        // 检查http响应状态码
        let status = http_resp.status();
        let body = http_resp.text().await?;
        if status == StatusCode::NOT_FOUND {
            return Ok(SkipSegments(Vec::new()));
        } else if status != StatusCode::OK {
            return Err(eyre!("预料之外的状态码({status}): {body}"));
        }
        // 尝试将body解析为SkipSegments
        let skip_segments: SkipSegments = serde_json::from_str(&body)
            .wrap_err(format!("将body解析为SkipSegments失败: {body}"))?;

        Ok(skip_segments)
    }

    pub fn get_cookie(&self) -> String {
        let sessdata = self.app.get_config().read().sessdata.clone();
        format!("SESSDATA={}", encode_sessdata(&sessdata))
    }
}

struct BiliApiRetryableStrategy;

impl RetryableStrategy for BiliApiRetryableStrategy {
    fn handle(
        &self,
        res: &Result<reqwest::Response, reqwest_middleware::Error>,
    ) -> Option<Retryable> {
        match res {
            Ok(resp) if resp.status() == StatusCode::PRECONDITION_FAILED => {
                Some(Retryable::Transient)
            }
            _ => DefaultRetryableStrategy.handle(res),
        }
    }
}

fn create_api_client(app: &AppHandle) -> ClientWithMiddleware {
    let retry_policy = ExponentialBackoff::builder()
        .retry_bounds(Duration::from_millis(500), Duration::from_secs(5))
        .jitter(Jitter::Bounded)
        .build_with_max_retries(3);

    let mut headers = HeaderMap::new();
    headers.insert("user-agent", HeaderValue::from_static(USER_AGENT));
    headers.insert("referer", HeaderValue::from_static(REFERRER));

    let client = reqwest::ClientBuilder::new()
        .set_proxy(app, "api_client")
        .connect_timeout(Duration::from_secs(10))
        .timeout(Duration::from_secs(20))
        .pool_max_idle_per_host(8)
        .tcp_nodelay(true)
        .default_headers(headers)
        .build()
        .unwrap();

    reqwest_middleware::ClientBuilder::new(client)
        .with(RetryTransientMiddleware::new_with_policy_and_strategy(
            retry_policy,
            BiliApiRetryableStrategy,
        ))
        .build()
}

fn create_media_client(app: &AppHandle) -> ClientWithMiddleware {
    let retry_policy = ExponentialBackoff::builder()
        .retry_bounds(Duration::from_millis(300), Duration::from_secs(3))
        .jitter(Jitter::Bounded)
        .build_with_max_retries(2);

    let mut headers = HeaderMap::new();
    headers.insert("user-agent", HeaderValue::from_static(USER_AGENT));
    headers.insert("referer", HeaderValue::from_static(REFERRER));

    let client = reqwest::ClientBuilder::new()
        .set_proxy(app, "media_client")
        .connect_timeout(Duration::from_secs(10))
        .read_timeout(Duration::from_secs(30))
        .pool_max_idle_per_host(32)
        .tcp_nodelay(true)
        .default_headers(headers)
        .build()
        .unwrap();

    reqwest_middleware::ClientBuilder::new(client)
        .with(RetryTransientMiddleware::new_with_policy(retry_policy))
        .build()
}

fn create_content_length_client(app: &AppHandle) -> ClientWithMiddleware {
    let retry_policy = ExponentialBackoff::builder()
        .retry_bounds(Duration::from_millis(300), Duration::from_secs(2))
        .jitter(Jitter::Bounded)
        .build_with_max_retries(2);

    let mut headers = HeaderMap::new();
    headers.insert("user-agent", HeaderValue::from_static(USER_AGENT));
    headers.insert("referer", HeaderValue::from_static(REFERRER));

    let client = reqwest::ClientBuilder::new()
        .set_proxy(app, "content_length_client")
        .connect_timeout(Duration::from_secs(8))
        .timeout(Duration::from_secs(12))
        .pool_max_idle_per_host(8)
        .tcp_nodelay(true)
        .default_headers(headers)
        .build()
        .unwrap();

    reqwest_middleware::ClientBuilder::new(client)
        .with(RetryTransientMiddleware::new_with_policy(retry_policy))
        .build()
}

fn extract_host(url: &str) -> Option<String> {
    reqwest::Url::parse(url)
        .ok()?
        .host_str()
        .map(str::to_ascii_lowercase)
}

fn is_bad_upos_host(host: &str) -> bool {
    BAD_UPOS_HOSTS.contains(&host)
}

fn is_bad_upos_url(url: &str) -> bool {
    extract_host(url).is_some_and(|h| is_bad_upos_host(&h))
}

fn is_healthy_upos_host(host: &str) -> bool {
    HEALTHY_UPOS_MIRRORS.contains(&host)
}

fn is_upos_bilivideo_host(host: &str) -> bool {
    host.starts_with("upos-") && host.ends_with(".bilivideo.com")
}

pub fn rewrite_url_host(url: &str, new_host: &str) -> Option<String> {
    let mut parsed = reqwest::Url::parse(url).ok()?;
    parsed.set_host(Some(new_host)).ok()?;
    Some(parsed.into())
}

#[cfg(test)]
pub fn sort_and_dedup_media_urls(urls: Vec<String>) -> Vec<String> {
    let mut seen = HashSet::new();
    let mut deduped: Vec<(u8, usize, String)> = Vec::new();

    for (index, raw_url) in urls.into_iter().enumerate() {
        let url = raw_url.trim().to_string();
        if url.is_empty() || !seen.insert(url.clone()) {
            continue;
        }
        let tier = media_url_tier(&url, false);
        deduped.push((tier, index, url));
    }

    deduped.sort_by_key(|(tier, index, _)| (*tier, *index));
    deduped.into_iter().map(|(_, _, url)| url).collect()
}

pub fn expand_with_healthy_upos_mirrors(urls: Vec<String>) -> Vec<String> {
    let mut seen = HashSet::new();
    let mut deduped: Vec<(u8, usize, String)> = Vec::new();
    let mut preferred_template: Option<String> = None;
    let mut fallback_template: Option<String> = None;

    for (index, raw_url) in urls.into_iter().enumerate() {
        let url = raw_url.trim().to_string();
        if url.is_empty() || !seen.insert(url.clone()) {
            continue;
        }
        if let Some(host) = extract_host(&url)
            && is_upos_bilivideo_host(&host)
        {
            let is_pcdn_like =
                url.contains("mcdn") || url.contains("szbdyd") || url.contains("pcdn");
            if !is_pcdn_like && preferred_template.is_none() {
                preferred_template = Some(url.clone());
            } else if fallback_template.is_none() {
                fallback_template = Some(url.clone());
            }
        }
        let tier = media_url_tier(&url, false);
        deduped.push((tier, index, url));
    }

    if let Some(template) = preferred_template.or(fallback_template) {
        let orig_len = deduped.len();
        for (synth_offset, mirror) in HEALTHY_UPOS_MIRRORS.iter().enumerate() {
            if let Some(rewritten) = rewrite_url_host(&template, mirror)
                && seen.insert(rewritten.clone())
            {
                let tier = media_url_tier(&rewritten, true);
                deduped.push((tier, orig_len + synth_offset, rewritten));
            }
        }
    }

    deduped.sort_by_key(|(tier, index, _)| (*tier, *index));
    deduped.into_iter().map(|(_, _, url)| url).collect()
}

fn media_url_tier(url: &str, synthesized: bool) -> u8 {
    let host = extract_host(url);
    let is_pcdn_like = url.contains("mcdn") || url.contains("szbdyd") || url.contains("pcdn");
    let is_upos = url.starts_with("https://upos-");
    let is_bad = host.as_deref().is_some_and(is_bad_upos_host);
    let is_healthy = host.as_deref().is_some_and(is_healthy_upos_host);

    if is_bad {
        6
    } else if synthesized {
        2
    } else if is_upos && !is_pcdn_like && is_healthy {
        0
    } else if is_upos && !is_pcdn_like {
        1
    } else if is_upos && is_pcdn_like {
        3
    } else if !is_upos && !is_pcdn_like {
        4
    } else {
        5
    }
}

pub fn encode_sessdata(raw: &str) -> String {
    let trimmed = raw.trim().trim_end_matches(';');
    let decoded = percent_decode(trimmed);
    percent_encode_unreserved(&decoded)
}

fn percent_decode(input: &str) -> Vec<u8> {
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%'
            && i + 2 < bytes.len()
            && let (Some(hi), Some(lo)) = (hex_val(bytes[i + 1]), hex_val(bytes[i + 2]))
        {
            out.push((hi << 4) | lo);
            i += 3;
            continue;
        }
        out.push(bytes[i]);
        i += 1;
    }
    out
}

fn hex_val(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

fn percent_encode_unreserved(bytes: &[u8]) -> String {
    use std::fmt::Write;
    let mut out = String::with_capacity(bytes.len());
    for &b in bytes {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~') {
            out.push(b as char);
        } else {
            let _ = write!(out, "%{b:02X}");
        }
    }
    out
}

trait ClientBuilderExt {
    fn set_proxy(self, app: &AppHandle, client_name: &str) -> Self;
}

impl ClientBuilderExt for reqwest::ClientBuilder {
    fn set_proxy(self, app: &AppHandle, client_name: &str) -> reqwest::ClientBuilder {
        let proxy_mode = app.get_config().read().proxy_mode;
        match proxy_mode {
            ProxyMode::NoProxy => self.no_proxy(),
            ProxyMode::System => self,
            ProxyMode::Custom => {
                let config = app.get_config().inner().read();
                let proxy_host = &config.proxy_host;
                let proxy_port = &config.proxy_port;
                let proxy_url = format!("http://{proxy_host}:{proxy_port}");

                match reqwest::Proxy::all(&proxy_url).map_err(eyre::Report::from) {
                    Ok(proxy) => self.proxy(proxy),
                    Err(err) => {
                        let err_title = format!("{client_name}将`{proxy_url}`设为代理失败，将直连");
                        let message = err.to_message();
                        tracing::error!(err_title, message);
                        self.no_proxy()
                    }
                }
            }
        }
    }
}

#[derive(Default, Debug, Clone, Serialize, Deserialize)]
pub struct BiliResp {
    pub code: i64,
    #[serde(default, alias = "message")]
    pub msg: String,
    #[serde(alias = "result")]
    pub data: Option<serde_json::Value>,
}

#[cfg(test)]
mod tests {
    use super::{
        HEALTHY_UPOS_MIRRORS, encode_sessdata, expand_with_healthy_upos_mirrors, rewrite_url_host,
        sort_and_dedup_media_urls,
    };

    #[test]
    fn encode_sessdata_avoids_double_encoding() {
        assert_eq!(encode_sessdata("abc,123*456;"), "abc%2C123%2A456");
        assert_eq!(encode_sessdata("abc%2C123%2a456;"), "abc%2C123%2A456");
        assert_eq!(encode_sessdata("plain-token_1.2~3"), "plain-token_1.2~3");
    }

    #[test]
    fn sort_and_dedup_media_urls_prioritizes_upos_over_pcdn() {
        let urls = vec![
            "".to_string(),
            "https://upos-sz-mirrorhw.bilivideo.com/a.m4s".to_string(),
            "https://xy1.mcdn.bilivideo.cn/a.m4s".to_string(),
            "https://mirror.example.com/a.m4s".to_string(),
            "https://upos-sz-mirrorcos.bilivideo.com/mcdn/a.m4s".to_string(),
            "https://upos-sz-mirrorcos.bilivideo.com/a.m4s".to_string(),
            "https://upos-sz-mirrorcos.bilivideo.com/a.m4s".to_string(),
        ];
        assert_eq!(
            sort_and_dedup_media_urls(urls),
            vec![
                "https://upos-sz-mirrorcos.bilivideo.com/a.m4s",
                "https://upos-sz-mirrorcos.bilivideo.com/mcdn/a.m4s",
                "https://mirror.example.com/a.m4s",
                "https://xy1.mcdn.bilivideo.cn/a.m4s",
                "https://upos-sz-mirrorhw.bilivideo.com/a.m4s",
            ]
        );
    }

    #[test]
    fn rewrite_url_host_preserves_path_and_signed_query() {
        let src = "https://upos-sz-mirrorhw.bilivideo.com/upgcxcode/12/34/56.m4s?e=ig8euxZM2rNcNbdlhoNvNC8BqJIzNbfq&upsig=abc%2Fdef==&deadline=1700000000";
        let rewritten = rewrite_url_host(src, "upos-sz-mirrorhwb.bilivideo.com")
            .expect("rewrite_url_host should succeed");
        assert_eq!(
            rewritten,
            "https://upos-sz-mirrorhwb.bilivideo.com/upgcxcode/12/34/56.m4s?e=ig8euxZM2rNcNbdlhoNvNC8BqJIzNbfq&upsig=abc%2Fdef==&deadline=1700000000"
        );
    }

    #[test]
    fn expand_with_healthy_upos_mirrors_avoids_bad_huawei_hosts_and_synthesizes_mirrors() {
        let urls = vec![
            "https://upos-sz-mirrorhw.bilivideo.com/video.m4s?upsig=sig1".to_string(),
            "https://upos-sz-mirrorhwo1.bilivideo.com/video.m4s?upsig=sig1".to_string(),
            "https://upos-sz-estghw.bilivideo.com/video.m4s?upsig=sig1".to_string(),
            "https://xy1.mcdn.bilivideo.cn/video.m4s?upsig=sig1".to_string(),
        ];
        let expanded = expand_with_healthy_upos_mirrors(urls);
        let mut expected: Vec<String> = HEALTHY_UPOS_MIRRORS
            .iter()
            .map(|h| format!("https://{h}/video.m4s?upsig=sig1"))
            .collect();
        expected.push("https://xy1.mcdn.bilivideo.cn/video.m4s?upsig=sig1".to_string());
        expected.push("https://upos-sz-mirrorhw.bilivideo.com/video.m4s?upsig=sig1".to_string());
        expected.push("https://upos-sz-mirrorhwo1.bilivideo.com/video.m4s?upsig=sig1".to_string());
        expected.push("https://upos-sz-estghw.bilivideo.com/video.m4s?upsig=sig1".to_string());
        assert_eq!(expanded, expected);
    }

    #[test]
    fn expand_with_healthy_upos_mirrors_keeps_api_healthy_mirror_first_and_leaves_non_upos_alone() {
        let with_healthy = vec![
            "https://upos-sz-mirrorhw.bilivideo.com/v.m4s?sig=1".to_string(),
            "https://upos-sz-estgcos.bilivideo.com/v.m4s?sig=2".to_string(),
        ];
        let expanded = expand_with_healthy_upos_mirrors(with_healthy);
        assert_eq!(
            expanded[0],
            "https://upos-sz-estgcos.bilivideo.com/v.m4s?sig=2"
        );
        assert_eq!(
            expanded[1],
            "https://upos-sz-mirrorhwb.bilivideo.com/v.m4s?sig=1"
        );
        assert_eq!(
            expanded.last().map(String::as_str),
            Some("https://upos-sz-mirrorhw.bilivideo.com/v.m4s?sig=1")
        );

        let non_upos = vec!["https://mirror.example.com/v.m4s?sig=3".to_string()];
        assert_eq!(expand_with_healthy_upos_mirrors(non_upos.clone()), non_upos);
    }
}
