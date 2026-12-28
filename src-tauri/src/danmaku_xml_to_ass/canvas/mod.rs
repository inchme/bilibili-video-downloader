//! 决定绘画策略

use float_ord::FloatOrd;
use lane::{Collision, Lane};
use serde::{Deserialize, Serialize};
use specta::Type;

use super::{
    danmaku::Danmaku,
    drawable::{DrawEffect, Drawable},
};
mod lane;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Type)]
pub struct CanvasConfig {
    /// 弹幕在屏幕上的【持续时间】，单位为秒，可以有小数
    pub duration: f64,
    /// 渲染的屏幕分辨率，这个并不会影响渲染区域的大小，只是字体的相对大小，可以不用改动
    pub width: u32,
    /// 渲染的屏幕分辨率，这个并不会影响渲染区域的大小，只是字体的相对大小，可以不用改动
    pub height: u32,
    /// 使用字体名称
    pub font: String,
    /// 弹幕字体大小
    pub font_size: u32,
    /// 是一个比例数，用来计算平衡不同字体的宽度
    /// 有的字体比较粗、比较宽，可以适当调大（如 1.4、1.6）
    /// 有的字体比较细、比较窄，可以适当调小（如 1.0、1.2）
    pub width_ratio: f64,
    /// 用来调整弹幕时间的水平距离，单位是像素，如果想拉开弹幕之间的距离，可以调大
    pub horizontal_gap: f64,
    /// 计算弹幕高度的数值，即【行高度/行间距】。数值越大，弹幕的垂直距离越大
    pub lane_size: u32,
    /// 【正常弹幕的屏幕填充占比】，默认为 50%，即“半屏填充”。
    pub float_percentage: f64,
    /// 屏幕上底部弹幕最多高度百分比
    #[serde(skip)]
    pub bottom_percentage: f64,
    /// 弹幕的不透明度，越小越透明，越大越不透明
    pub alpha: f64,
    /// 字体是否加粗
    pub bold: bool,
    /// 弹幕的描边宽度，单位为像素
    pub outline: f64,
    /// 弹幕时间轴偏移，>0 会让弹幕延后，<0 会让弹幕提前，单位为秒
    pub time_offset: f64,
}

impl Default for CanvasConfig {
    fn default() -> Self {
        CanvasConfig {
            duration: 15.0,
            width: 1280,
            height: 720,
            font: "黑体".to_string(),
            font_size: 25,
            width_ratio: 1.2,
            horizontal_gap: 20.0,
            lane_size: 32,
            float_percentage: 0.5,
            bottom_percentage: 0.3,
            alpha: 0.7,
            bold: false,
            outline: 0.8,
            time_offset: 0.0,
        }
    }
}

impl CanvasConfig {
    fn sanitized(mut self) -> Self {
        self.duration = if self.duration.is_finite() && self.duration >= 0.1 {
            self.duration
        } else {
            15.0
        };
        self.width = self.width.max(1);
        self.height = self.height.max(1);
        self.lane_size = self.lane_size.max(1);
        self.float_percentage = if self.float_percentage.is_finite() {
            self.float_percentage.clamp(0.0, 1.0)
        } else {
            0.5
        };
        self.bottom_percentage = if self.bottom_percentage.is_finite() {
            self.bottom_percentage.clamp(0.0, 1.0)
        } else {
            0.3
        };
        self.alpha = if self.alpha.is_finite() {
            self.alpha.clamp(0.0, 1.0)
        } else {
            0.7
        };
        self.width_ratio = if self.width_ratio.is_finite() && self.width_ratio > 0.0 {
            self.width_ratio
        } else {
            1.2
        };
        self
    }

    #[allow(clippy::cast_possible_truncation)]
    #[allow(clippy::cast_lossless)]
    #[allow(clippy::cast_sign_loss)]
    pub fn canvas(self) -> Canvas {
        let config = self.sanitized();
        let lane_size = config.lane_size as f64;
        let float_lanes_cnt = (config.float_percentage * config.height as f64 / lane_size) as usize;
        let bottom_lanes_cnt =
            (config.bottom_percentage * config.height as f64 / lane_size) as usize;

        Canvas {
            config,
            float_lanes: vec![None; float_lanes_cnt],
            bottom_lanes: vec![None; bottom_lanes_cnt],
        }
    }

    #[allow(clippy::cast_possible_truncation)]
    #[allow(clippy::cast_sign_loss)]
    pub fn get_opacity(&self) -> u8 {
        let alpha = if self.alpha.is_finite() {
            self.alpha.clamp(0.0, 1.0)
        } else {
            0.7
        };
        255 - (alpha * 255.0).round() as u8
    }
}

pub struct Canvas {
    pub config: CanvasConfig,
    pub float_lanes: Vec<Option<Lane>>,
    #[allow(dead_code)]
    pub bottom_lanes: Vec<Option<Lane>>,
}

impl Canvas {
    pub fn draw(&mut self, mut danmaku: Danmaku) -> Option<Drawable> {
        use super::danmaku::DanmakuType::{Bottom, Float, Reverse, Top};
        danmaku.timeline_s += self.config.time_offset;
        if danmaku.timeline_s < 0.0 {
            return None;
        }
        match danmaku.r#type {
            Float => self.draw_float(danmaku),
            Bottom | Top | Reverse => {
                // 不喜欢底部弹幕，直接转成 Float
                // 这是 feature 不是 bug
                danmaku.r#type = Float;
                self.draw_float(danmaku)
            }
        }
    }

    fn draw_float(&mut self, mut danmaku: Danmaku) -> Option<Drawable> {
        let mut collisions = Vec::with_capacity(self.float_lanes.len());
        for (idx, lane) in self.float_lanes.iter_mut().enumerate() {
            match lane {
                // 优先画不存在的槽位
                None => {
                    return Some(self.draw_float_in_lane(danmaku, idx));
                }
                Some(l) => {
                    let col = l.available_for(&danmaku, &self.config);
                    match col {
                        Collision::Separate { .. } | Collision::NotEnoughTime { .. } => {
                            return Some(self.draw_float_in_lane(danmaku, idx));
                        }
                        Collision::Collide { time_needed } => {
                            collisions.push((FloatOrd(time_needed), idx));
                        }
                    }
                }
            }
        }
        // 允许部分弹幕在延迟后填充
        if !collisions.is_empty() {
            collisions.sort_unstable();
            let (FloatOrd(time_need), lane_idx) = collisions[0];
            if time_need < 1.0 {
                // 只允许延迟 1s
                danmaku.timeline_s += time_need + 0.01; // 间隔也不要太小了
                return Some(self.draw_float_in_lane(danmaku, lane_idx));
            }
        }
        None
    }

    #[allow(clippy::cast_possible_truncation)]
    #[allow(clippy::cast_possible_wrap)]
    fn draw_float_in_lane(&mut self, danmaku: Danmaku, lane_idx: usize) -> Drawable {
        self.float_lanes[lane_idx] = Some(Lane::draw(&danmaku, &self.config));
        let y = lane_idx as i32 * self.config.lane_size as i32;
        let l = danmaku.length(&self.config);
        Drawable::new(
            danmaku,
            self.config.duration,
            "Float",
            DrawEffect::Move {
                start: (self.config.width as i32, y),
                end: (-(l as i32), y),
            },
        )
    }
}

#[cfg(test)]
mod tests {
    use super::CanvasConfig;
    use crate::danmaku_xml_to_ass::{
        danmaku::{Danmaku, DanmakuType},
        drawable::DrawEffect,
    };

    #[test]
    fn canvas_handles_zero_and_non_finite_config_safely() {
        let cfg = CanvasConfig {
            duration: 0.0,
            width: 0,
            height: 0,
            font: "黑体".to_string(),
            font_size: 25,
            width_ratio: f64::NAN,
            horizontal_gap: 20.0,
            lane_size: 0,
            float_percentage: -1.0,
            bottom_percentage: f64::INFINITY,
            alpha: f64::NAN,
            bold: false,
            outline: 0.8,
            time_offset: 0.0,
        };

        assert_eq!(cfg.get_opacity(), 76);

        let mut canvas = cfg.canvas();
        assert!(canvas.config.duration.is_finite() && canvas.config.duration >= 0.1);
        assert!(canvas.config.width >= 1);
        assert!(canvas.config.height >= 1);
        assert!(canvas.config.lane_size >= 1);
        assert!(canvas.config.width_ratio.is_finite() && canvas.config.width_ratio > 0.0);
        assert_eq!(canvas.config.float_percentage, 0.0);
        assert!((canvas.config.bottom_percentage - 0.3).abs() < f64::EPSILON);

        let dm = Danmaku {
            timeline_s: 1.0,
            content: "测试弹幕".to_string(),
            r#type: DanmakuType::Float,
            fontsize: 25,
            rgb: (255, 255, 255),
        };
        assert!(canvas.draw(dm.clone()).is_none());

        let mut zero_wh = CanvasConfig {
            duration: 0.0,
            lane_size: 0,
            width: 0,
            height: 0,
            width_ratio: 0.0,
            ..CanvasConfig::default()
        }
        .canvas();
        assert_eq!(zero_wh.config.width, 1);
        assert_eq!(zero_wh.config.height, 1);
        assert_eq!(zero_wh.config.lane_size, 1);
        assert!(zero_wh.draw(dm.clone()).is_none());

        let mut active_cfg = CanvasConfig {
            duration: 0.0,
            lane_size: 0,
            width: 0,
            width_ratio: 0.0,
            ..CanvasConfig::default()
        }
        .canvas();
        let drawn1 = active_cfg.draw(dm.clone()).expect("first draw succeeds");
        assert!(drawn1.duration.is_finite() && drawn1.duration >= 0.1);
        if let DrawEffect::Move { start, end } = drawn1.effect {
            assert!(start.0 >= 1);
            assert!(end.0 <= 0);
        }
        let mut dm2 = dm;
        dm2.timeline_s = 1.2;
        let _ = active_cfg.draw(dm2);
    }
}
