use std::{
    fs::File,
    io::{BufReader, Read},
    path::{Path, PathBuf},
};

use byteorder::{BigEndian, ReadBytesExt};
use eyre::{OptionExt, WrapErr, eyre};
use tracing::instrument;

use crate::{
    danmaku_xml_to_ass::{DamakuXmlDTag, DanmakuXmlITag},
    protobuf::DmSegMobileReply,
};

pub fn filename_filter(s: &str) -> String {
    let filtered = s
        .chars()
        .map(|c| match c {
            '\\' | '/' | '\n' => ' ',
            c if c.is_control() => ' ',
            ':' => '：',
            '*' => '⭐',
            '?' => '？',
            '"' => '\'',
            '<' => '《',
            '>' => '》',
            '|' => '丨',
            _ => c,
        })
        .collect::<String>()
        .trim()
        .trim_end_matches('.')
        .trim()
        .to_string();

    if is_windows_reserved_name(&filtered) {
        format!("{filtered}_")
    } else {
        filtered
    }
}

fn is_windows_reserved_name(name: &str) -> bool {
    let stem = name.split('.').next().unwrap_or(name);
    matches!(
        stem.to_ascii_uppercase().as_str(),
        "CON"
            | "PRN"
            | "AUX"
            | "NUL"
            | "COM1"
            | "COM2"
            | "COM3"
            | "COM4"
            | "COM5"
            | "COM6"
            | "COM7"
            | "COM8"
            | "COM9"
            | "LPT1"
            | "LPT2"
            | "LPT3"
            | "LPT4"
            | "LPT5"
            | "LPT6"
            | "LPT7"
            | "LPT8"
            | "LPT9"
    )
}

pub fn normalize_http_url(url: &str) -> Option<String> {
    let trimmed = url.trim();
    if trimmed.is_empty() {
        return None;
    }
    if trimmed.starts_with("//") {
        Some(format!("https:{trimmed}"))
    } else if trimmed.starts_with("http://") || trimmed.starts_with("https://") {
        Some(trimmed.to_string())
    } else {
        Some(format!("https://{trimmed}"))
    }
}

enum BoxSizeField {
    SizeExtendToEnd,
    LargeSize,
    NormalSize(u32),
}

impl From<u32> for BoxSizeField {
    fn from(size: u32) -> Self {
        match size {
            0 => BoxSizeField::SizeExtendToEnd,
            1 => BoxSizeField::LargeSize,
            _ => BoxSizeField::NormalSize(size),
        }
    }
}

#[instrument(level = "error", skip_all, fields(file_path = ?file_path))]
pub fn is_mp4_complete(file_path: &Path) -> eyre::Result<bool> {
    let file = File::open(file_path).wrap_err(format!("打开文件`{}`失败", file_path.display()))?;
    let real_size = file
        .metadata()
        .wrap_err(format!("获取文件`{}`元数据失败", file_path.display()))?
        .len();
    let mut reader = BufReader::new(file);
    let mut total_size: u64 = 0;

    let mut has_moov_box = false;
    let mut is_first_box = true;

    loop {
        // 读取Box尺寸字段
        let box_size_field: BoxSizeField = match reader.read_u32::<BigEndian>() {
            Ok(s) => s.into(),
            Err(e) if e.kind() == std::io::ErrorKind::UnexpectedEof => break, // 正常结束
            Err(e) => return Err(eyre!(e)),
        };
        // 读取Box类型字段
        let mut box_type_bytes = [0u8; 4];
        if let Err(e) = reader.read_exact(&mut box_type_bytes) {
            // 如果在读取type时就结束了，说明文件在box header中间被截断
            if e.kind() == std::io::ErrorKind::UnexpectedEof {
                return Ok(false);
            }
            return Err(eyre!(e));
        }
        // 如果是第一个Box，检查是否是 'ftyp' Box
        if is_first_box {
            if &box_type_bytes != b"ftyp" {
                // 如果第一个box不是 'ftyp'，则认为它不是一个标准的MP4文件
                return Ok(false);
            }
            is_first_box = false;
        }
        // 检查是否有 'moov' Box
        if &box_type_bytes == b"moov" {
            has_moov_box = true;
        }

        let remaining = real_size.saturating_sub(total_size);

        // 获取Box尺寸
        let box_size = match box_size_field {
            // Box延伸到文件末尾时，需已看到 moov 且当前 box 类型非全零（避免全零预分配文件误判为完整）
            BoxSizeField::SizeExtendToEnd => return Ok(has_moov_box && box_type_bytes != [0u8; 4]),
            BoxSizeField::LargeSize => {
                // 对于尺寸非常大的Box(大于4GB)，其真实的尺寸是一个64位的整数，紧跟在类型字段后面
                let large_box_size = match reader.read_u64::<BigEndian>() {
                    Ok(s) => s,
                    Err(e) if e.kind() == std::io::ErrorKind::UnexpectedEof => return Ok(false),
                    Err(e) => return Err(eyre!(e)),
                };
                // 头部总共16字节(box_size 4 + box_type 4 + large_box_size 8)
                if large_box_size < 16 || large_box_size > remaining {
                    return Ok(false);
                }
                // 跳过Box剩余的部分
                #[allow(clippy::cast_possible_wrap)]
                reader.seek_relative((large_box_size - 16) as i64)?;
                large_box_size
            }
            BoxSizeField::NormalSize(box_size) => {
                // 头部总共8字节 (size 4 + type 4)
                if box_size < 8 || u64::from(box_size) > remaining {
                    return Ok(false);
                }
                // 跳过Box剩余的部分
                reader.seek_relative(i64::from(box_size - 8))?;

                u64::from(box_size)
            }
        };

        total_size += box_size;

        if total_size > real_size {
            // 如果总大小超过了实际文件大小，说明有问题
            return Ok(false);
        }
    }

    Ok(real_size == total_size && has_moov_box)
}

pub trait ToXml {
    fn to_xml(&self, cid: i64) -> eyre::Result<String>;
}

impl ToXml for Vec<DmSegMobileReply> {
    #[instrument(level = "error", skip_all, fields(cid = cid))]
    fn to_xml(&self, cid: i64) -> eyre::Result<String> {
        let elems = self
            .iter()
            .flat_map(|reply| &reply.elems)
            .map(|elem| DamakuXmlDTag {
                p: format!(
                    "{},{},{},{},{},{},{},{}",
                    elem.progress / 1000,
                    elem.mode,
                    elem.fontsize,
                    elem.color,
                    elem.ctime,
                    elem.pool,
                    elem.mid_hash.clone(),
                    elem.id_str.clone(),
                ),
                body: Some(elem.content.clone()),
            })
            .collect();

        let i_tag = DanmakuXmlITag { chatid: cid, elems };

        let xml = yaserde::ser::to_string(&i_tag).map_err(|e| eyre!(e))?;

        Ok(xml)
    }
}

#[allow(clippy::cast_possible_truncation)]
#[allow(clippy::cast_sign_loss)]
#[allow(clippy::similar_names)]
pub fn seconds_to_srt_time(seconds: f64) -> String {
    let total_ms = (seconds * 1000.0).round() as u64;
    let ms = total_ms % 1000;
    let total_s = total_ms / 1000;
    let s = total_s % 60;
    let total_m = total_s / 60;
    let m = total_m % 60;
    let h = total_m / 60;
    format!("{h:02}:{m:02}:{s:02},{ms:03}")
}

#[instrument(level = "error", skip_all)]
pub fn get_ffmpeg_program() -> eyre::Result<PathBuf> {
    let ffmpeg_program = std::env::current_exe()
        .wrap_err("获取当前可执行文件路径失败")?
        .parent()
        .ok_or_eyre("获取当前可执行文件所在目录失败")?
        .join("com.lanyeeee.bilibili-video-downloader-ffmpeg");

    Ok(ffmpeg_program)
}

pub fn write_file_atomic(target: &std::path::Path, content: &[u8]) -> std::io::Result<()> {
    const MAX_RENAME_ATTEMPTS: usize = 3;
    let mut tmp_os = target.as_os_str().to_os_string();
    tmp_os.push(".tmp");
    let tmp_path = PathBuf::from(tmp_os);
    std::fs::write(&tmp_path, content)?;

    let mut last_err = None;
    for attempt in 0..MAX_RENAME_ATTEMPTS {
        match std::fs::rename(&tmp_path, target) {
            Ok(()) => return Ok(()),
            Err(err)
                if err.kind() == std::io::ErrorKind::PermissionDenied
                    && attempt + 1 < MAX_RENAME_ATTEMPTS =>
            {
                last_err = Some(err);
                std::thread::sleep(std::time::Duration::from_millis(15));
            }
            Err(err) => {
                let _ = std::fs::remove_file(&tmp_path);
                return Err(err);
            }
        }
    }

    let _ = std::fs::remove_file(&tmp_path);
    Err(last_err
        .unwrap_or_else(|| std::io::Error::new(std::io::ErrorKind::PermissionDenied, "重命名失败")))
}

#[cfg(test)]
mod tests {
    use super::{filename_filter, is_mp4_complete, normalize_http_url, write_file_atomic};

    fn write_temp_file(name: &str, bytes: &[u8]) -> std::path::PathBuf {
        let path = std::env::temp_dir().join(format!(
            "bili_util_test_{name}_{}_{}.mp4",
            std::process::id(),
            rand::random::<u64>()
        ));
        std::fs::write(&path, bytes).expect("write temp file");
        path
    }

    #[test]
    fn filename_filter_strips_control_chars_and_illegal_symbols() {
        assert_eq!(
            filename_filter("foo\r\n\t\x00bar:baz?."),
            "foo    bar：baz？"
        );
    }

    #[test]
    fn filename_filter_handles_windows_reserved_names() {
        assert_eq!(filename_filter("CON"), "CON_");
        assert_eq!(filename_filter("nul"), "nul_");
        assert_eq!(filename_filter("com1."), "com1_");
        assert_eq!(filename_filter("LPT9"), "LPT9_");
        assert_eq!(filename_filter("console"), "console");
    }

    #[test]
    fn is_mp4_complete_validates_ftyp_moov_and_rejects_zero_filled_or_truncated() {
        let mut valid = Vec::new();
        valid.extend_from_slice(&12u32.to_be_bytes());
        valid.extend_from_slice(b"ftypisom");
        valid.extend_from_slice(&8u32.to_be_bytes());
        valid.extend_from_slice(b"moov");
        let valid_path = write_temp_file("valid", &valid);
        assert!(is_mp4_complete(&valid_path).expect("check valid"));
        let _ = std::fs::remove_file(&valid_path);

        let mut zero_filled = Vec::new();
        zero_filled.extend_from_slice(&12u32.to_be_bytes());
        zero_filled.extend_from_slice(b"ftypisom");
        zero_filled.extend_from_slice(&8u32.to_be_bytes());
        zero_filled.extend_from_slice(b"moov");
        zero_filled.extend_from_slice(&[0u8; 16]);
        let zero_path = write_temp_file("zero", &zero_filled);
        assert!(!is_mp4_complete(&zero_path).expect("check zero-filled"));
        let _ = std::fs::remove_file(&zero_path);

        let mut truncated = Vec::new();
        truncated.extend_from_slice(&12u32.to_be_bytes());
        truncated.extend_from_slice(b"ftypisom");
        truncated.extend_from_slice(&100u32.to_be_bytes());
        truncated.extend_from_slice(b"moov");
        let truncated_path = write_temp_file("truncated", &truncated);
        assert!(!is_mp4_complete(&truncated_path).expect("check truncated"));
        let _ = std::fs::remove_file(&truncated_path);

        let empty_path = write_temp_file("empty", &[0u8; 32]);
        assert!(!is_mp4_complete(&empty_path).expect("check all zeros"));
        let _ = std::fs::remove_file(&empty_path);
    }

    #[test]
    fn normalize_http_url_handles_common_variants() {
        assert_eq!(normalize_http_url(""), None);
        assert_eq!(normalize_http_url("   "), None);
        assert_eq!(
            normalize_http_url("//aisubtitle.hdslb.com/bfs/subtitle/a.json"),
            Some("https://aisubtitle.hdslb.com/bfs/subtitle/a.json".to_string())
        );
        assert_eq!(
            normalize_http_url("http://example.com/a.json"),
            Some("http://example.com/a.json".to_string())
        );
        assert_eq!(
            normalize_http_url("https://example.com/a.json"),
            Some("https://example.com/a.json".to_string())
        );
        assert_eq!(
            normalize_http_url("example.com/a.json"),
            Some("https://example.com/a.json".to_string())
        );
    }

    #[test]
    fn write_file_atomic_creates_overwrites_and_cleans_tmp() {
        let dir = std::env::temp_dir().join(format!(
            "bili_atomic_test_{}_{}",
            std::process::id(),
            rand::random::<u64>()
        ));
        std::fs::create_dir_all(&dir).expect("create temp dir");
        let target = dir.join("task.json");
        let tmp = dir.join("task.json.tmp");

        write_file_atomic(&target, br#"{"v":1}"#).expect("first write");
        assert_eq!(std::fs::read(&target).expect("read v1"), br#"{"v":1}"#);
        assert!(!tmp.exists());

        write_file_atomic(&target, br#"{"v":2}"#).expect("overwrite");
        assert_eq!(std::fs::read(&target).expect("read v2"), br#"{"v":2}"#);
        assert!(!tmp.exists());

        let _ = std::fs::remove_dir_all(&dir);
    }
}
