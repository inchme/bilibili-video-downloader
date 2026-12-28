use std::{
    collections::HashSet,
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering},
    },
    time::{Duration, Instant},
};

use base64::{Engine, engine::general_purpose};
use bytes::Bytes;
use eyre::{OptionExt, WrapErr, eyre};
use parking_lot::RwLock;
use prost::Message;
use reqwest::StatusCode;
use reqwest_middleware::ClientWithMiddleware;
use reqwest_retry::{Jitter, RetryTransientMiddleware, policies::ExponentialBackoff};
use serde::{Deserialize, Serialize};
use serde_json::json;
use tauri::{
    AppHandle,
    http::{HeaderMap, HeaderValue},
};
use tokio::{sync::Semaphore, task::JoinSet};
use tracing::{Instrument, instrument};

use crate::{
    bili_cookies::{BiliSessionCookies, current_unix_secs, hmac_sha256_hex},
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
const FALLBACK_USER_AGENT: &str = "curl/8.7.1";
const REFERRER: &str = "https://www.bilibili.com/";
const ORIGIN: &str = "https://www.bilibili.com";
const DM_IMG_INTER: &str = r#"{"ds":[],"wh":[0,0,0],"of":[0,0,0]}"#;
const API_CONCURRENCY_LIMIT: usize = 4;
const DANMAKU_SEG_CONCURRENCY: usize = 6;
const CONTENT_LENGTH_PROBE_BATCH_SIZE: usize = 3;
const SESSION_INIT_COOLDOWN: Duration = Duration::from_secs(30);
const SESSION_FORCE_REFRESH_COOLDOWN: Duration = Duration::from_secs(60);
const PREFER_VIEW_FALLBACK_TTL: Duration = Duration::from_secs(300);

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

enum ApiFetchOutcome<T> {
    Ok(T),
    Http412(String),
    WbiInvalid(eyre::Report),
    Err(eyre::Report),
}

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
    pub session_cookies: Arc<RwLock<BiliSessionCookies>>,
    pub session_init_lock: Arc<tokio::sync::Mutex<()>>,
    pub prefer_view_fallback_until: Arc<RwLock<Option<Instant>>>,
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
            session_cookies: Arc::new(RwLock::new(BiliSessionCookies::new_local())),
            session_init_lock: Arc::new(tokio::sync::Mutex::new(())),
            prefer_view_fallback_until: Arc::new(RwLock::new(None)),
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
        *self.session_cookies.write() = BiliSessionCookies::new_local();
        *self.prefer_view_fallback_until.write() = None;
        if let Ok(mut cache) = self.wbi_keys_cache.try_write() {
            *cache = None;
        } else {
            let cache = Arc::clone(&self.wbi_keys_cache);
            tauri::async_runtime::spawn(async move {
                *cache.write().await = None;
            });
        }
    }

    pub fn record_dede_user_id(&self, mid: i64) {
        if mid > 0 {
            self.session_cookies.write().dede_user_id = Some(mid);
        }
    }

    /// 确保会话指纹 Cookie（buvid3/buvid4/bili_ticket）已就绪；调用前切勿持有 `api_sem`。
    pub async fn ensure_session_cookies(&self) {
        {
            let cookies = self.session_cookies.read();
            if cookies.is_fresh() || !cookies.can_attempt_refresh(SESSION_INIT_COOLDOWN) {
                return;
            }
        }
        let _guard = self.session_init_lock.lock().await;
        {
            let cookies = self.session_cookies.read();
            if cookies.is_fresh() || !cookies.can_attempt_refresh(SESSION_INIT_COOLDOWN) {
                return;
            }
        }
        self.refresh_session_cookies_locked(false).await;
    }

    /// 遇 412 风控时尝试刷新设备指纹 Cookie（受 60 秒冷却节流）；调用前切勿持有 `api_sem`。
    pub async fn force_refresh_session_cookies(&self) -> bool {
        if !self
            .session_cookies
            .read()
            .can_attempt_refresh(SESSION_FORCE_REFRESH_COOLDOWN)
        {
            return false;
        }
        let _guard = self.session_init_lock.lock().await;
        if !self
            .session_cookies
            .read()
            .can_attempt_refresh(SESSION_FORCE_REFRESH_COOLDOWN)
        {
            return false;
        }
        self.refresh_session_cookies_locked(true).await
    }

    async fn refresh_session_cookies_locked(&self, force: bool) -> bool {
        {
            let mut cookies = self.session_cookies.write();
            cookies.last_refresh_attempt = Some(Instant::now());
            if force {
                cookies.regenerate_b_lsid();
            }
        }

        let client = self.api_client.read().clone();
        let mut updated = false;

        // 1. 拉取 buvid3 / buvid4
        match client
            .get("https://api.bilibili.com/x/frontend/finger/spi")
            .send()
            .await
        {
            Ok(resp) if resp.status() == StatusCode::OK => {
                if let Ok(body) = resp.text().await
                    && let Ok(bili_resp) = serde_json::from_str::<BiliResp>(&body)
                    && bili_resp.code == 0
                    && let Some(data) = bili_resp.data
                {
                    let b3 = data
                        .get("b_3")
                        .and_then(|v| v.as_str())
                        .filter(|s| !s.is_empty())
                        .map(str::to_string);
                    let b4 = data
                        .get("b_4")
                        .and_then(|v| v.as_str())
                        .filter(|s| !s.is_empty())
                        .map(str::to_string);
                    let mut cookies = self.session_cookies.write();
                    if let Some(val) = b3 {
                        cookies.buvid3 = Some(val);
                        updated = true;
                    }
                    if let Some(val) = b4 {
                        cookies.buvid4 = Some(val);
                    }
                }
            }
            Ok(resp) => {
                tracing::warn!(status = %resp.status(), "获取 buvid 指纹失败");
            }
            Err(err) => {
                tracing::warn!(err = %err, "请求 buvid 指纹接口失败");
            }
        }

        // 2. 生成 bili_ticket
        let ts = current_unix_secs();
        let hexsign = hmac_sha256_hex(b"XgwSnGZ1p", format!("ts{ts}").as_bytes());
        let ticket_params = [
            ("key_id", "ec02".to_string()),
            ("hexsign", hexsign),
            ("context[ts]", ts.to_string()),
            ("csrf", String::new()),
        ];
        match client
            .post("https://api.bilibili.com/bapis/bilibili.api.ticket.v1.Ticket/GenWebTicket")
            .query(&ticket_params)
            .send()
            .await
        {
            Ok(resp) if resp.status() == StatusCode::OK => {
                if let Ok(body) = resp.text().await
                    && let Ok(bili_resp) = serde_json::from_str::<BiliResp>(&body)
                    && bili_resp.code == 0
                    && let Some(data) = bili_resp.data
                    && let Some(ticket) = data
                        .get("ticket")
                        .and_then(|v| v.as_str())
                        .filter(|s| !s.is_empty())
                        .map(str::to_string)
                {
                    let created_at = data.get("created_at").and_then(serde_json::Value::as_u64);
                    let ttl = data.get("ttl").and_then(serde_json::Value::as_u64);
                    let expires = match (created_at, ttl) {
                        (Some(c), Some(t)) => c.saturating_add(t),
                        _ => ts.saturating_add(3 * 24 * 3600),
                    };
                    let mut cookies = self.session_cookies.write();
                    cookies.bili_ticket = Some(ticket);
                    cookies.bili_ticket_expires = Some(expires);
                    updated = true;
                }
            }
            Ok(resp) => {
                tracing::warn!(status = %resp.status(), "获取 bili_ticket 失败");
            }
            Err(err) => {
                tracing::warn!(err = %err, "请求 GenWebTicket 接口失败");
            }
        }

        if updated {
            self.session_cookies.write().fetched_at = Some(Instant::now());
        }
        updated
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
            return Err(summarize_unexpected_status(status, &body));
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
            return Err(summarize_unexpected_status(status, &body));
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
        self.ensure_session_cookies().await;
        let cookie = self
            .session_cookies
            .read()
            .build_cookie_string(&encode_sessdata(sessdata));
        // 发送获取用户信息的请求
        let request = self
            .api_client
            .read()
            .get("https://api.bilibili.com/x/web-interface/nav")
            .header("cookie", cookie);
        let http_resp = request.send().await?;
        // 检查http响应状态码
        let status = http_resp.status();
        let body = http_resp.text().await?;
        if status != StatusCode::OK {
            return Err(summarize_unexpected_status(status, &body));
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
        self.record_dede_user_id(user_info.mid);

        Ok(user_info)
    }

    async fn fetch_bili_data<T: serde::de::DeserializeOwned>(
        &self,
        url: &str,
        params: &[(&str, String)],
        ua_override: Option<&str>,
        wrap_name: &str,
    ) -> ApiFetchOutcome<T> {
        let client = self.api_client.read().clone();
        let cookie = self.get_cookie();
        let Ok(_permit) = self.api_sem.acquire().await else {
            return ApiFetchOutcome::Err(eyre!("API 信号量已关闭"));
        };
        let mut request = client.get(url).query(params).header("cookie", cookie);
        if let Some(ua) = ua_override {
            request = request.header("user-agent", ua);
        }
        let http_resp = match request.send().await {
            Ok(resp) => resp,
            Err(err) => return ApiFetchOutcome::Err(err.into()),
        };
        let status = http_resp.status();
        let body = match http_resp.text().await {
            Ok(text) => text,
            Err(err) => return ApiFetchOutcome::Err(err.into()),
        };
        if status == StatusCode::PRECONDITION_FAILED {
            return ApiFetchOutcome::Http412(body);
        }
        if status != StatusCode::OK {
            return ApiFetchOutcome::Err(summarize_unexpected_status(status, &body));
        }
        let bili_resp: BiliResp = match serde_json::from_str(&body)
            .wrap_err(format!("将body解析为BiliResp失败: {body}"))
        {
            Ok(resp) => resp,
            Err(err) => return ApiFetchOutcome::Err(err),
        };
        if matches!(bili_resp.code, -352 | -403) {
            return ApiFetchOutcome::WbiInvalid(eyre!("预料之外的code: {bili_resp:?}"));
        }
        if bili_resp.code != 0 {
            return ApiFetchOutcome::Err(eyre!("预料之外的code: {bili_resp:?}"));
        }
        let Some(data) = bili_resp.data else {
            return ApiFetchOutcome::Err(eyre!("BiliResp中不存在data字段: {bili_resp:?}"));
        };
        let data_str = data.to_string();
        match serde_json::from_str::<T>(&data_str)
            .wrap_err(format!("将data解析为{wrap_name}失败: {data_str}"))
        {
            Ok(val) => ApiFetchOutcome::Ok(val),
            Err(err) => ApiFetchOutcome::Err(err),
        }
    }

    async fn fetch_normal_info_wbi(
        &self,
        base_params: &[(&str, String)],
    ) -> ApiFetchOutcome<NormalInfo> {
        let mut params = base_params.to_vec();
        self.try_wbi(&mut params).await;
        match self
            .fetch_bili_data::<NormalInfo>(
                "https://api.bilibili.com/x/web-interface/wbi/view",
                &params,
                None,
                "NormalInfo",
            )
            .await
        {
            ApiFetchOutcome::WbiInvalid(_) => {
                self.invalidate_wbi_keys_cache().await;
                let mut retry_params = base_params.to_vec();
                self.try_wbi(&mut retry_params).await;
                self.fetch_bili_data::<NormalInfo>(
                    "https://api.bilibili.com/x/web-interface/wbi/view",
                    &retry_params,
                    None,
                    "NormalInfo",
                )
                .await
            }
            other => other,
        }
    }

    async fn fetch_normal_info_legacy(
        &self,
        base_params: &[(&str, String)],
    ) -> ApiFetchOutcome<NormalInfo> {
        self.fetch_bili_data::<NormalInfo>(
            "https://api.bilibili.com/x/web-interface/view",
            base_params,
            Some(FALLBACK_USER_AGENT),
            "NormalInfo",
        )
        .await
    }

    async fn fetch_wbi_with_legacy_fallback<T: serde::de::DeserializeOwned>(
        &self,
        wbi_url: &str,
        legacy_url: &str,
        base_params: &[(&str, String)],
        include_dm_params: bool,
        wrap_name: &str,
    ) -> eyre::Result<T> {
        let mut params = base_params.to_vec();
        if include_dm_params {
            append_wbi_dm_params(&mut params, true);
        }
        self.try_wbi(&mut params).await;

        match self
            .fetch_bili_data::<T>(wbi_url, &params, None, wrap_name)
            .await
        {
            ApiFetchOutcome::Ok(val) => Ok(val),
            ApiFetchOutcome::WbiInvalid(_) => {
                self.invalidate_wbi_keys_cache().await;
                let mut retry_params = base_params.to_vec();
                if include_dm_params {
                    append_wbi_dm_params(&mut retry_params, true);
                }
                self.try_wbi(&mut retry_params).await;
                match self
                    .fetch_bili_data::<T>(wbi_url, &retry_params, None, wrap_name)
                    .await
                {
                    ApiFetchOutcome::Ok(val) => Ok(val),
                    ApiFetchOutcome::Http412(body) => Err(summarize_unexpected_status(
                        StatusCode::PRECONDITION_FAILED,
                        &body,
                    )),
                    ApiFetchOutcome::WbiInvalid(err) | ApiFetchOutcome::Err(err) => Err(err),
                }
            }
            ApiFetchOutcome::Http412(body) => {
                tracing::warn!(url = wbi_url, "WBI 接口返回 412，尝试刷新指纹并降级旧接口");
                self.force_refresh_session_cookies().await;
                match self
                    .fetch_bili_data::<T>(
                        legacy_url,
                        base_params,
                        Some(FALLBACK_USER_AGENT),
                        wrap_name,
                    )
                    .await
                {
                    ApiFetchOutcome::Ok(val) => Ok(val),
                    ApiFetchOutcome::Http412(fallback_body) => {
                        tracing::debug!(
                            body_preview = truncate_utf8(&body, 300),
                            "原 WBI 接口 412 响应"
                        );
                        Err(summarize_unexpected_status(
                            StatusCode::PRECONDITION_FAILED,
                            &fallback_body,
                        ))
                    }
                    ApiFetchOutcome::WbiInvalid(err) | ApiFetchOutcome::Err(err) => Err(err),
                }
            }
            ApiFetchOutcome::Err(err) => Err(err),
        }
    }

    #[instrument(level = "error", skip_all, fields(bvid = params.get_bvid(), aid = params.get_aid()))]
    pub async fn get_normal_info(&self, params: GetNormalInfoParams) -> eyre::Result<NormalInfo> {
        use GetNormalInfoParams::{Aid, Bvid};
        self.ensure_session_cookies().await;
        let base_params: Vec<(&str, String)> = match params {
            Bvid(bvid) => vec![("bvid", bvid)],
            Aid(aid) => {
                if let Some(bvid) = crate::bili_cookies::aid_to_bvid(aid) {
                    vec![("bvid", bvid)]
                } else {
                    vec![("aid", aid.to_string())]
                }
            }
        };

        let prefer_fallback = self
            .prefer_view_fallback_until
            .read()
            .is_some_and(|until| Instant::now() < until);

        if prefer_fallback {
            match self.fetch_normal_info_legacy(&base_params).await {
                ApiFetchOutcome::Ok(info) => return Ok(info),
                ApiFetchOutcome::Http412(_) => {
                    *self.prefer_view_fallback_until.write() = None;
                    self.force_refresh_session_cookies().await;
                    return match self.fetch_normal_info_wbi(&base_params).await {
                        ApiFetchOutcome::Ok(info) => Ok(info),
                        ApiFetchOutcome::Http412(body) => Err(summarize_unexpected_status(
                            StatusCode::PRECONDITION_FAILED,
                            &body,
                        )),
                        ApiFetchOutcome::WbiInvalid(err) | ApiFetchOutcome::Err(err) => Err(err),
                    };
                }
                ApiFetchOutcome::WbiInvalid(err) | ApiFetchOutcome::Err(err) => return Err(err),
            }
        }

        match self.fetch_normal_info_wbi(&base_params).await {
            ApiFetchOutcome::Ok(info) => Ok(info),
            ApiFetchOutcome::Http412(body) => {
                tracing::warn!("wbi/view 返回 412，尝试刷新指纹并降级到 view 接口");
                self.force_refresh_session_cookies().await;
                match self.fetch_normal_info_legacy(&base_params).await {
                    ApiFetchOutcome::Ok(info) => {
                        *self.prefer_view_fallback_until.write() =
                            Some(Instant::now() + PREFER_VIEW_FALLBACK_TTL);
                        Ok(info)
                    }
                    ApiFetchOutcome::Http412(fallback_body) => {
                        tracing::debug!(
                            body_preview = truncate_utf8(&body, 300),
                            "原 wbi/view 412 响应"
                        );
                        Err(summarize_unexpected_status(
                            StatusCode::PRECONDITION_FAILED,
                            &fallback_body,
                        ))
                    }
                    ApiFetchOutcome::WbiInvalid(err) | ApiFetchOutcome::Err(err) => Err(err),
                }
            }
            ApiFetchOutcome::WbiInvalid(err) | ApiFetchOutcome::Err(err) => Err(err),
        }
    }

    #[instrument(level = "error", skip_all, fields(ep_id = params.get_ep_id(), season_id = params.get_season_id()))]
    pub async fn get_bangumi_info(
        &self,
        params: GetBangumiInfoParams,
    ) -> eyre::Result<BangumiInfo> {
        use GetBangumiInfoParams::{EpId, SeasonId};
        self.ensure_session_cookies().await;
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
            return Err(summarize_unexpected_status(status, &body));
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
        self.ensure_session_cookies().await;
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
            return Err(summarize_unexpected_status(status, &body));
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
        self.ensure_session_cookies().await;
        let mut params: Vec<(&str, String)> = vec![
            ("pn", params.pn.to_string()),
            ("ps", "42".to_string()),
            ("mid", params.mid.to_string()),
        ];
        append_wbi_dm_params(&mut params, false);
        self.wbi(&mut params).await?;
        let cookie = self.get_cookie();
        let cookie_header = if cookie.contains("DedeUserID=") {
            cookie
        } else {
            // 不带DedeUserID会随机触发412错误
            format!("DedeUserID=1; {cookie}")
        };
        let _permit = self.api_sem.acquire().await?;

        let request = self
            .api_client
            .read()
            .get("https://api.bilibili.com/x/space/wbi/arc/search")
            .query(&params)
            .header("cookie", cookie_header);
        let http_resp = request.send().await?;
        // 检查http响应状态码
        let status = http_resp.status();
        let body = http_resp.text().await?;
        if status != StatusCode::OK {
            return Err(summarize_unexpected_status(status, &body));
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
        self.ensure_session_cookies().await;
        let base_params: Vec<(&str, String)> = vec![
            ("bvid", bvid.to_string()),
            ("cid", cid.to_string()),
            ("qn", "127".to_string()),
            ("fnval", "4048".to_string()),
            ("fourk", "1".to_string()),
        ];
        self.fetch_wbi_with_legacy_fallback(
            "https://api.bilibili.com/x/player/wbi/playurl",
            "https://api.bilibili.com/x/player/playurl",
            &base_params,
            true,
            "NormalMediaUrl",
        )
        .await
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
        self.ensure_session_cookies().await;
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
            return Err(summarize_unexpected_status(status, &body));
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
        self.ensure_session_cookies().await;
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
            return Err(summarize_unexpected_status(status, &body));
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
        self.ensure_session_cookies().await;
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
            return Err(summarize_unexpected_status(status, &body));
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
        self.ensure_session_cookies().await;
        let base_params: Vec<(&str, String)> =
            vec![("aid", aid.to_string()), ("cid", cid.to_string())];
        self.fetch_wbi_with_legacy_fallback(
            "https://api.bilibili.com/x/player/wbi/v2",
            "https://api.bilibili.com/x/player/v2",
            &base_params,
            true,
            "PlayerInfo",
        )
        .await
    }

    #[instrument(level = "error", skip_all)]
    pub async fn get_fav_folders(&self, uid: i64) -> eyre::Result<FavFolders> {
        self.ensure_session_cookies().await;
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
            return Err(summarize_unexpected_status(status, &body));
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
        self.ensure_session_cookies().await;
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
            return Err(summarize_unexpected_status(status, &body));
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
        self.ensure_session_cookies().await;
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
            return Err(summarize_unexpected_status(status, &body));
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
        self.ensure_session_cookies().await;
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
            return Err(summarize_unexpected_status(status, &body));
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
        self.ensure_session_cookies().await;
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
            return Err(summarize_unexpected_status(status, &body));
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
        byte_per_sec: &AtomicU64,
    ) -> eyre::Result<Bytes> {
        let request = self
            .media_client
            .read()
            .get(media_url)
            .header("range", format!("bytes={start}-{end}"));
        let mut http_resp = request.send().await?;
        // 检查http响应状态码
        let status = http_resp.status();
        if status != StatusCode::PARTIAL_CONTENT && !(status == StatusCode::OK && start == 0) {
            return Err(eyre::Report::new(MediaStatusError(status)));
        }

        let expected_len = end
            .checked_sub(start)
            .and_then(|d| d.checked_add(1))
            .ok_or_eyre("分片范围无效")?;
        let capacity = usize::try_from(expected_len).wrap_err("分片范围超出内存上限")?;
        let mut buf = Vec::with_capacity(capacity);

        while let Some(piece) = http_resp.chunk().await? {
            if (buf.len() as u64).saturating_add(piece.len() as u64) > expected_len {
                return Err(eyre!(
                    "分片数据长度超出预期: 期望 {expected_len} 字节，已超出上限"
                ));
            }
            byte_per_sec.fetch_add(piece.len() as u64, Ordering::Relaxed);
            buf.extend_from_slice(&piece);
        }

        if buf.len() as u64 != expected_len {
            return Err(eyre!(
                "分片数据长度不匹配: 期望 {expected_len} 字节，实际 {} 字节",
                buf.len()
            ));
        }

        Ok(Bytes::from(buf))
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
        self.ensure_session_cookies().await;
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
                    return Err(summarize_unexpected_status(status, &body));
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
            return Err(summarize_unexpected_status(status, &body));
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
            return Err(summarize_unexpected_status(status, &body));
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
        self.ensure_session_cookies().await;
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
            return Err(summarize_unexpected_status(status, &body));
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
            return Err(summarize_unexpected_status(status, &body));
        }
        // 尝试将body解析为SkipSegments
        let skip_segments: SkipSegments = serde_json::from_str(&body)
            .wrap_err(format!("将body解析为SkipSegments失败: {body}"))?;

        Ok(skip_segments)
    }

    pub fn get_cookie(&self) -> String {
        let sessdata = self.app.get_config().read().sessdata.clone();
        let encoded = encode_sessdata(&sessdata);
        self.session_cookies.read().build_cookie_string(&encoded)
    }
}

fn append_wbi_dm_params(params: &mut Vec<(&str, String)>, include_web_location: bool) {
    fn random_base64() -> String {
        let random_bytes: Vec<u8> = (0..48).map(|_| rand::random_range(32..=127)).collect();
        general_purpose::STANDARD.encode(&random_bytes)
    }

    let mut dm_img_str = random_base64();
    dm_img_str.truncate(dm_img_str.len().saturating_sub(2));

    let mut dm_cover_img_str = random_base64();
    dm_cover_img_str.truncate(dm_cover_img_str.len().saturating_sub(2));

    if include_web_location {
        params.push(("web_location", "1315873".to_string()));
    }
    params.push(("dm_img_list", "[]".to_string()));
    params.push(("dm_img_str", dm_img_str));
    params.push(("dm_cover_img_str", dm_cover_img_str));
    params.push(("dm_img_inter", DM_IMG_INTER.to_string()));
}

fn is_html_body(body: &str) -> bool {
    let bytes = body.trim_start().as_bytes();
    bytes.get(..5).is_some_and(|prefix| {
        prefix.eq_ignore_ascii_case(b"<!doc") || prefix.eq_ignore_ascii_case(b"<html")
    })
}

fn truncate_utf8(s: &str, max_bytes: usize) -> &str {
    if s.len() <= max_bytes {
        return s;
    }
    let mut end = max_bytes;
    while end > 0 && !s.is_char_boundary(end) {
        end -= 1;
    }
    &s[..end]
}

pub(crate) fn summarize_unexpected_status(status: StatusCode, body: &str) -> eyre::Report {
    if status == StatusCode::PRECONDITION_FAILED {
        tracing::debug!(
            body_preview = truncate_utf8(body, 300),
            "B站接口返回 412 响应正文"
        );
        return eyre!(
            "触发B站风控限制(412 Precondition Failed)：请求过于频繁或当前网络/代理IP受限，请稍等片刻或关闭代理后重试"
        );
    }
    if is_html_body(body) {
        return eyre!("预料之外的状态码({status}): 服务端返回了 HTML 错误页面");
    }
    let truncated = truncate_utf8(body, 400);
    if truncated.len() < body.len() {
        eyre!("预料之外的状态码({status}): {truncated}...")
    } else {
        eyre!("预料之外的状态码({status}): {body}")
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
    headers.insert("origin", HeaderValue::from_static(ORIGIN));
    headers.insert(
        "accept",
        HeaderValue::from_static("application/json, text/plain, */*"),
    );
    headers.insert(
        "accept-language",
        HeaderValue::from_static("zh-CN,zh;q=0.9,en;q=0.8"),
    );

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
        .with(RetryTransientMiddleware::new_with_policy(retry_policy))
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
    use reqwest::StatusCode;

    use super::{
        HEALTHY_UPOS_MIRRORS, encode_sessdata, expand_with_healthy_upos_mirrors, rewrite_url_host,
        sort_and_dedup_media_urls, summarize_unexpected_status,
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

    #[test]
    fn summarize_unexpected_status_formats_412_html_and_long_body() {
        let html_412 = "<!DOCTYPE html><html lang=\"zh-cn\"><title>出错啦!</title></html>";
        let err_412 = summarize_unexpected_status(StatusCode::PRECONDITION_FAILED, html_412);
        let msg_412 = err_412.to_string();
        assert!(msg_412.contains("412 Precondition Failed"));
        assert!(!msg_412.contains("<!DOCTYPE"));

        let html_500 = "  <html><body>error</body></html>";
        let err_500 = summarize_unexpected_status(StatusCode::INTERNAL_SERVER_ERROR, html_500);
        let msg_500 = err_500.to_string();
        assert!(msg_500.contains("HTML 错误页面"));
        assert!(!msg_500.contains("<body>"));

        let long_utf8 = "中".repeat(200);
        let err_long = summarize_unexpected_status(StatusCode::BAD_GATEWAY, &long_utf8);
        let msg_long = err_long.to_string();
        assert!(msg_long.ends_with("..."));
        assert!(msg_long.len() < long_utf8.len());
    }
}
