pub mod ass_writer;
pub mod canvas;
pub mod danmaku;
pub mod drawable;

use std::{cmp::Ordering, fs::File};

use ass_writer::AssWriter;
use canvas::CanvasConfig;
use danmaku::{Danmaku, DanmakuType};
use eyre::eyre;
use tracing::instrument;

#[allow(unreachable_code)]
mod xml_model {
    use yaserde::{YaDeserialize, YaSerialize};

    #[derive(YaSerialize, YaDeserialize)]
    #[yaserde(rename = "d")]
    pub struct DamakuXmlDTag {
        #[yaserde(attribute = true)]
        pub p: String,
        #[yaserde(text = true)]
        pub body: Option<String>,
    }

    #[derive(YaSerialize, YaDeserialize)]
    #[yaserde(rename = "i")]
    pub struct DanmakuXmlITag {
        pub chatid: i64,
        #[yaserde(rename = "d")]
        pub elems: Vec<DamakuXmlDTag>,
    }
}

pub use xml_model::{DamakuXmlDTag, DanmakuXmlITag};

#[instrument(level = "error", skip_all)]
pub fn xml_to_ass(
    xml: &str,
    ass_file: File,
    title: String,
    config: CanvasConfig,
) -> eyre::Result<()> {
    let mut writer = AssWriter::new(ass_file, title, config.clone())?;
    let mut canvas = config.canvas();

    let mut danmakus: Vec<Danmaku> = xml_to_danmakus(xml)?;
    danmakus.sort_by(|a, b| {
        a.timeline_s
            .partial_cmp(&b.timeline_s)
            .unwrap_or(Ordering::Equal)
    });

    for danmaku in danmakus {
        if let Some(drawable) = canvas.draw(danmaku) {
            writer.write(drawable)?;
        }
    }

    writer.flush()?;

    Ok(())
}

trait ToDanmakuType {
    fn to_danmaku_type(&self) -> eyre::Result<DanmakuType>;
}

impl ToDanmakuType for u32 {
    #[instrument(level = "error", skip_all)]
    fn to_danmaku_type(&self) -> eyre::Result<DanmakuType> {
        match self {
            1..=3 => Ok(DanmakuType::Float),
            4 => Ok(DanmakuType::Bottom),
            5 => Ok(DanmakuType::Top),
            6 => Ok(DanmakuType::Reverse),
            _ => Err(eyre!("未知的弹幕类型：{self}")),
        }
    }
}

#[instrument(level = "error", skip_all)]
pub fn xml_to_danmakus(xml: &str) -> eyre::Result<Vec<Danmaku>> {
    let xml = sanitize_xml(xml);
    let i_tag: DanmakuXmlITag = yaserde::de::from_str(&xml).map_err(|e| eyre!(e))?;

    let mut danmakus = Vec::new();
    let mut skipped_count: usize = 0;

    for elem in i_tag.elems {
        let Some(content) = elem.body else {
            continue;
        };

        let mut p_attr = elem.p.split(',');

        let Some(timeline_s) = p_attr
            .next()
            .and_then(|s| s.parse::<f64>().ok())
            .filter(|t| t.is_finite())
        else {
            skipped_count += 1;
            tracing::debug!(p = elem.p.as_str(), "跳过不支持或格式异常的弹幕");
            continue;
        };

        let Some(r#type) = p_attr
            .next()
            .and_then(|s| s.parse::<u32>().ok())
            .and_then(|num| num.to_danmaku_type().ok())
        else {
            skipped_count += 1;
            tracing::debug!(p = elem.p.as_str(), "跳过不支持或格式异常的弹幕");
            continue;
        };

        let Some(fontsize) = p_attr.next().and_then(|s| s.parse::<u32>().ok()) else {
            skipped_count += 1;
            tracing::debug!(p = elem.p.as_str(), "跳过不支持或格式异常的弹幕");
            continue;
        };

        let Some(rgb) = p_attr.next().and_then(|s| s.parse::<u32>().ok()) else {
            skipped_count += 1;
            tracing::debug!(p = elem.p.as_str(), "跳过不支持或格式异常的弹幕");
            continue;
        };

        // rgb 是个数字，类似 0x010203
        let r = (rgb >> 16) & 0xff;
        let g = (rgb >> 8) & 0xff;
        let b = rgb & 0xff;

        let danmaku = Danmaku {
            timeline_s,
            content,
            r#type,
            fontsize,
            rgb: (r as u8, g as u8, b as u8),
        };

        danmakus.push(danmaku);
    }

    if skipped_count > 0 {
        tracing::warn!(
            skipped_count,
            "已跳过不支持或格式异常的弹幕，其余弹幕继续转换"
        );
    }

    Ok(danmakus)
}

fn sanitize_xml(s: &str) -> String {
    fn is_valid_xml_char(c: char) -> bool {
        matches!(c,
            '\u{0009}' |
            '\u{000A}' |
            '\u{000D}' |
            '\u{0020}'..='\u{D7FF}' |
            '\u{E000}'..='\u{FFFD}' |
            '\u{10000}'..='\u{10FFFF}'
        )
    }
    s.chars().filter(|&c| is_valid_xml_char(c)).collect()
}

#[cfg(test)]
mod tests {
    use std::io::{Read, Seek, SeekFrom};

    use super::{canvas::CanvasConfig, danmaku::DanmakuType, xml_to_ass, xml_to_danmakus};

    #[test]
    fn xml_to_danmakus_parses_modes_1_through_6() {
        let xml = r#"<i><chatid>1</chatid>
            <d p="1.5,1,25,16777215,0,0,a,1">m1</d>
            <d p="2.0,2,25,16711680,0,0,a,2">m2</d>
            <d p="3.0,3,25,65280,0,0,a,3">m3</d>
            <d p="4.0,4,25,255,0,0,a,4">m4</d>
            <d p="5.0,5,25,0,0,0,a,5">m5</d>
            <d p="6.0,6,25,16777215,0,0,a,6">m6</d>
        </i>"#;

        let danmakus = xml_to_danmakus(xml).expect("should parse valid modes");
        assert_eq!(danmakus.len(), 6);
        assert_eq!(danmakus[0].r#type, DanmakuType::Float);
        assert_eq!(danmakus[1].r#type, DanmakuType::Float);
        assert_eq!(danmakus[2].r#type, DanmakuType::Float);
        assert_eq!(danmakus[3].r#type, DanmakuType::Bottom);
        assert_eq!(danmakus[4].r#type, DanmakuType::Top);
        assert_eq!(danmakus[5].r#type, DanmakuType::Reverse);
        assert_eq!(danmakus[1].rgb, (255, 0, 0));
    }

    #[test]
    fn xml_to_danmakus_skips_advanced_and_malformed_entries() {
        let xml = r#"<i><chatid>1</chatid>
            <d p="1,1,25,16777215,0,0,a,1">ok1</d>
            <d p="2,7,25,16777215,0,0,a,2">advanced7</d>
            <d p="3,8,25,16777215,0,0,a,3">code8</d>
            <d p="4,9,25,16777215,0,0,a,4">bas9</d>
            <d p="bad,1,25,16777215">badtime</d>
            <d p="NaN,1,25,16777215">nantime</d>
            <d p="5,1,bad,16777215">badsize</d>
            <d p="6,1,25,bad">badcolor</d>
            <d p="7">short</d>
            <d p="8,1,25,16777215,0,0,a,8">ok2</d>
        </i>"#;

        let danmakus = xml_to_danmakus(xml).expect("should skip bad entries instead of failing");
        let contents: Vec<&str> = danmakus.iter().map(|d| d.content.as_str()).collect();
        assert_eq!(contents, vec!["ok1", "ok2"]);
    }

    #[test]
    fn xml_to_ass_writes_valid_output_with_mixed_advanced_danmaku() {
        let xml = r#"<i><chatid>1</chatid>
            <d p="1,7,25,16777215,0,0,a,1">advanced</d>
            <d p="2,1,25,16777215,0,0,a,2">hello world</d>
        </i>"#;

        let temp_path = std::env::temp_dir().join(format!(
            "bili_dm_test_{}_{}.ass",
            std::process::id(),
            rand::random::<u64>()
        ));
        let file = std::fs::File::create(&temp_path).expect("create temp ass file");
        xml_to_ass(xml, file, "test".to_string(), CanvasConfig::default())
            .expect("xml_to_ass should succeed");

        let mut content = String::new();
        let mut reader = std::fs::File::open(&temp_path).expect("open temp ass file");
        reader.seek(SeekFrom::Start(0)).expect("seek");
        reader.read_to_string(&mut content).expect("read ass file");
        let _ = std::fs::remove_file(&temp_path);

        assert!(content.contains("[Events]"));
        assert!(content.contains("hello world"));
        assert!(!content.contains("advanced"));
    }
}
