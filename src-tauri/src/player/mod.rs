//! PlayerEngine — thin playback pipeline (Symphonia decode + cpal output).
//! See docs/技术架构.md §2. Interface kept swappable for a future backend.

use std::path::Path;
use std::sync::Arc;

use anyhow::Result;
use serde::{Deserialize, Serialize};

pub mod engine;
pub mod replaygain;
pub mod resampler;
pub mod viz;

pub use engine::SymphoniaPlayer;
pub use replaygain::{ReplayGainInfo, ReplayGainMode};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TrackInfo {
    pub path: String,
    pub title: String,
    pub duration_ms: u64,
    pub sample_rate: u32,
    pub channels: u16,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct QueueItem {
    pub path: String,
    pub title: String,
    pub duration_ms: u64,
    /// 歌手（失效条目库内重匹配的线索；旧数据/无标签可为空）
    #[serde(default)]
    pub artist: String,
    /// 文件失效且库内未找回（播放时跳过，界面标「失效」）
    #[serde(default)]
    pub missing: bool,
}

/// 队列失效条目的兜底找回：给定条目（旧路径 + 歌手/歌名/时长线索），
/// 在工作库里找归档/移动后的新路径；找不到返回 None（调用方跳过并标记失效）。
/// 播放**不依赖**库：无库/查不到只是退化为跳过，不影响其余曲目。
pub type QueueHealer = Arc<dyn Fn(&QueueItem) -> Option<String> + Send + Sync>;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub enum PlayStatus {
    Stopped,
    Playing,
    Paused,
}

/// 循环模式（业界三态：关 → 列表循环 → 单曲循环；与随机正交）
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum RepeatMode {
    /// 顺序播完即停
    #[default]
    Off,
    /// 列表循环
    All,
    /// 单曲循环
    One,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PlayerSnapshot {
    pub status: PlayStatus,
    pub position_ms: u64,
    pub duration_ms: u64,
    pub volume: f32,
    pub track: Option<TrackInfo>,
    pub queue: Vec<QueueItem>,
    pub queue_index: Option<usize>,
    /// 随机播放（与循环独立）
    #[serde(default)]
    pub shuffle: bool,
    /// 循环模式
    #[serde(default)]
    pub repeat: RepeatMode,
    /// 响度均衡状态（UI 标识用；未启用/无标签为默认）
    #[serde(default)]
    pub replaygain: ReplayGainInfo,
    /// 播放失败等错误（取出即清，前端弹一次 toast；此前错误只在引擎内部打转，用户无感知）
    #[serde(default)]
    pub error: Option<String>,
}

/// Swappable playback engine surface (thin).
/// 契约样板（docs/技术架构.md §2）：现只有 Symphonia 一个实现、经 `Player` 直调，
/// 换后端（如 libmpv）时按此接口实现即可。
#[allow(dead_code)]
pub trait PlayerEngine {
    fn open(&mut self, path: &Path) -> Result<TrackInfo>;
    fn play(&mut self);
    fn pause(&mut self);
    fn seek(&mut self, ms: u64) -> Result<()>;
    fn set_queue(&mut self, items: Vec<QueueItem>);
    fn set_output_device(&mut self, id: &str) -> Result<()>;
    fn position(&self) -> u64;
    fn volume(&self) -> f32;
    fn set_volume(&mut self, v: f32);
}

/// Shared app-level player façade used by Tauri commands.
pub struct Player {
    pub engine: SymphoniaPlayer,
}

impl Player {
    pub fn new() -> Result<Self> {
        Ok(Self {
            engine: SymphoniaPlayer::new()?,
        })
    }

    pub fn snapshot(&self) -> PlayerSnapshot {
        self.engine.snapshot()
    }

    /// Play a single file (no queue change if empty).
    pub fn play_path(&mut self, path: &Path) -> Result<TrackInfo> {
        self.engine.play_path_at(path)
    }

    /// Play queue starting at index (items = full queue).
    /// 队列先同步写入 shared，再下发指令，避免首次点击时 play_index 读到空队列。
    pub fn play_queue(&mut self, items: Vec<QueueItem>, start: usize) -> Result<TrackInfo> {
        self.engine.play_queue_at(items, start)
    }

    /// 追加到当前队列末尾，排队等播放（不替换、不打断当前曲）。同 path 去重。
    pub fn enqueue(&mut self, items: Vec<QueueItem>) {
        self.engine.enqueue(items);
    }

    /// 移出队列第 index 首；移的是当前曲则续播下一首或停。
    pub fn remove_at(&mut self, index: usize) -> Result<()> {
        self.engine.remove_at(index)
    }

    /// 启动恢复上次播放列表（暂停在上次进度，不自动播）。
    pub fn restore_session(
        &mut self,
        items: Vec<QueueItem>,
        start: usize,
        position_ms: u64,
    ) -> Result<Option<TrackInfo>> {
        self.engine.restore_session(items, start, position_ms)
    }

    pub fn next(&mut self) -> Result<Option<TrackInfo>> {
        self.engine.next()
    }

    pub fn prev(&mut self) -> Result<Option<TrackInfo>> {
        self.engine.prev()
    }

    /// 安装队列失效条目的兜底找回（打开失效文件时由播放线程调用）。
    pub fn set_queue_healer(&self, healer: QueueHealer) {
        self.engine.set_queue_healer(healer);
    }

    /// 歌曲路径变更（归档整理/改名）后同步队列与当前曲，避免切歌打在旧路径上。
    pub fn rewrite_queue_path(&self, old: &str, new: &str) {
        self.engine.rewrite_queue_path(old, new);
    }

    pub fn set_shuffle(&mut self, on: bool) {
        self.engine.set_shuffle(on);
    }

    pub fn set_repeat(&mut self, mode: RepeatMode) {
        self.engine.set_repeat(mode);
    }

    /// 响度均衡模式；改完立刻按当前曲重算增益
    pub fn set_replaygain_mode(&mut self, mode: ReplayGainMode) {
        self.engine.set_replaygain_mode(mode);
    }

    /// Called periodically: auto-advance when track finished.
    pub fn tick(&mut self) -> Option<TrackInfo> {
        self.engine.poll_track_ended()
    }
}
