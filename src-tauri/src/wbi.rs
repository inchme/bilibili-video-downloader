use std::time::{SystemTime, UNIX_EPOCH};

use eyre::{OptionExt, WrapErr, eyre};
use md5::{Digest, Md5};
use serde::Deserialize;
use tracing::instrument;

use crate::bili_client::{BiliClient, BiliResp};

const MIXIN_KEY_ENC_TAB: [usize; 64] = [
    46, 47, 18, 2, 53, 8, 23, 32, 15, 50, 10, 31, 58, 3, 45, 35, 27, 43, 5, 49, 33, 9, 42, 19, 29,
    28, 14, 39, 12, 38, 41, 13, 37, 48, 7, 16, 24, 55, 40, 61, 26, 17, 0, 1, 60, 51, 30, 4, 22, 25,
    54, 21, 56, 59, 6, 63, 57, 62, 11, 36, 20, 34, 44, 52,
];

#[derive(Deserialize)]
struct WbiImgRespData {
    img_url: String,
    sub_url: String,
}

#[derive(Deserialize)]
struct WeiRespData {
    wbi_img: WbiImgRespData,
    #[serde(default)]
    mid: Option<i64>,
}

const WBI_CACHE_TTL: std::time::Duration = std::time::Duration::from_secs(3600);

impl BiliClient {
    // 尝试为请求参数进行 wbi 签名；签名失败时仅记录日志，保留原参数以便降级请求
    #[instrument(level = "error", skip_all)]
    pub async fn try_wbi(&self, params: &mut Vec<(&str, String)>) {
        if let Err(err) = self.wbi(params).await {
            tracing::warn!(
                err_title = "获取wbi签名失败，将尝试不带签名请求",
                message = format!("{err:?}")
            );
        }
    }

    // 为请求参数进行 wbi 签名
    #[instrument(level = "error", skip_all)]
    pub async fn wbi(&self, params: &mut Vec<(&str, String)>) -> eyre::Result<()> {
        let (img_key, sub_key) = self.get_wbi_keys().await.wrap_err("获取wbi keys失败")?;
        let mixin_key = get_mixin_key((img_key + &sub_key).as_bytes())?;

        let timestamp = SystemTime::now().duration_since(UNIX_EPOCH)?.as_secs();
        // 添加当前时间戳
        params.push(("wts", timestamp.to_string()));
        // 重新排序
        params.sort_by(|a, b| a.0.cmp(b.0));
        // 拼接参数
        let query = params
            .iter()
            .map(|(k, v)| format!("{}={}", get_url_encoded(k), get_url_encoded(v)))
            .collect::<Vec<_>>()
            .join("&");
        // 计算签名
        let web_sign = format!("{:x}", Md5::digest(query.clone() + &mixin_key));
        params.push(("w_rid", web_sign));
        Ok(())
    }

    #[instrument(level = "error", skip_all)]
    async fn get_wbi_keys(&self) -> eyre::Result<(String, String)> {
        {
            let cache = self.wbi_keys_cache.read().await;
            if let Some((img_key, sub_key, fetched_at)) = cache.as_ref()
                && fetched_at.elapsed() < WBI_CACHE_TTL
            {
                return Ok((img_key.clone(), sub_key.clone()));
            }
        }

        // 在获取 api_sem 之前先确保会话指纹 Cookie 就绪，避免信号量死锁
        self.ensure_session_cookies().await;

        let _permit = self.api_sem.acquire().await?;
        // 获取信号量后二次检查缓存，避免并发请求重复拉取 nav
        {
            let cache = self.wbi_keys_cache.read().await;
            if let Some((img_key, sub_key, fetched_at)) = cache.as_ref()
                && fetched_at.elapsed() < WBI_CACHE_TTL
            {
                return Ok((img_key.clone(), sub_key.clone()));
            }
        }

        let request = self
            .api_client
            .read()
            .get("https://api.bilibili.com/x/web-interface/nav")
            .header("Cookie", self.get_cookie());

        let http_resp = request.send().await?;
        // 检查http响应状态码
        let status = http_resp.status();
        let body = http_resp.text().await?;
        if status != reqwest::StatusCode::OK {
            return Err(crate::bili_client::summarize_unexpected_status(
                status, &body,
            ));
        }
        // 尝试将body解析为BiliResp
        let bili_resp: BiliResp =
            serde_json::from_str(&body).wrap_err(format!("将body解析为BiliResp失败: {body}"))?;
        // 检查BiliResp的data是否存在
        let Some(data) = bili_resp.data else {
            return Err(eyre!("BiliResp中不存在data字段: {bili_resp:?}"));
        };
        // 尝试将data解析为Data
        let data_str = data.to_string();
        let wei_resp_data: WeiRespData = serde_json::from_str(&data_str)
            .wrap_err(format!("将data解析为Data失败: {data_str}"))?;

        if let Some(mid) = wei_resp_data.mid {
            self.record_dede_user_id(mid);
        }

        let img_url = wei_resp_data.wbi_img.img_url;
        let sub_url = wei_resp_data.wbi_img.sub_url;

        let img_filename =
            take_filename(&img_url).ok_or_eyre(format!("从img_url中提取文件名失败: {img_url}"))?;
        let sub_filename =
            take_filename(&sub_url).ok_or_eyre(format!("从sub_url中提取文件名失败: {sub_url}"))?;

        *self.wbi_keys_cache.write().await = Some((
            img_filename.clone(),
            sub_filename.clone(),
            std::time::Instant::now(),
        ));

        Ok((img_filename, sub_filename))
    }

    pub async fn invalidate_wbi_keys_cache(&self) {
        *self.wbi_keys_cache.write().await = None;
    }
}

// 对 imgKey 和 subKey 进行字符顺序打乱编码
fn get_mixin_key(orig: &[u8]) -> eyre::Result<String> {
    if orig.len() < 64 {
        return Err(eyre!("wbi key 长度不足: {}", orig.len()));
    }
    Ok(MIXIN_KEY_ENC_TAB
        .iter()
        .take(32)
        .map(|&i| orig[i] as char)
        .collect::<String>())
}

fn get_url_encoded(s: &str) -> String {
    s.chars()
        .filter_map(|c| {
            if c.is_ascii_alphanumeric() || "-_.~".contains(c) {
                Some(c.to_string())
            } else {
                // 过滤 value 中的 "!'()*" 字符
                if "!'()*".contains(c) {
                    return None;
                }
                let encoded = c
                    .encode_utf8(&mut [0; 4])
                    .bytes()
                    .fold(String::new(), |acc, b| acc + &format!("%{b:02X}"));
                Some(encoded)
            }
        })
        .collect::<String>()
}

fn take_filename(url: &str) -> Option<String> {
    url.rsplit_once('/')
        .and_then(|(_, s)| s.rsplit_once('.'))
        .map(|(s, _)| s.to_string())
}
