//! Display layout validation and trial lifecycle (C-8, C-101, AC-15, AC-36).
//!
//! Preview is pure: it never writes a device. A trial runs for a bounded
//! 15-second window measured on a clock that includes suspend. Closing the
//! window, disconnecting, expiry or losing an output requests restoration of
//! the whole group; only a new presentation snapshot that matches the baseline
//! may report "restored".

use std::collections::{BTreeMap, BTreeSet};

pub const TRIAL_WINDOW_MS: u64 = 15_000;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DisplayOutput {
    pub id: String,
    pub generation: String,
    pub approved: bool,
    pub width: u32,
    pub height: u32,
    pub scale: String,
    pub refresh_hz: u32,
    pub allowed_scales: Vec<String>,
    pub allowed_refresh_hz: Vec<u32>,
}

impl DisplayOutput {
    pub fn supports_fractional_scale(&self) -> bool {
        self.allowed_scales
            .iter()
            .any(|scale| !is_integer_scale(scale))
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OutputPlacement {
    pub output_id: String,
    pub x: i32,
    pub y: i32,
    pub rotation: u16,
    pub scale: String,
    pub refresh_hz: u32,
    pub primary: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LayoutCandidate {
    pub placements: Vec<OutputPlacement>,
    pub expected_generations: BTreeMap<String, String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LogicalOutput {
    pub output_id: String,
    pub x: i32,
    pub y: i32,
    pub width: u32,
    pub height: u32,
    pub rotation: u16,
    pub scale: String,
    pub refresh_hz: u32,
    pub primary: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PresentationPlacement {
    pub output_id: String,
    pub x: i32,
    pub y: i32,
    pub width: u32,
    pub height: u32,
    pub scale: String,
    pub refresh_hz: u32,
    pub primary: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PresentationSnapshot {
    pub observed_at_ms: u64,
    pub placements: Vec<PresentationPlacement>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LayoutError {
    Empty,
    DuplicateOutput(String),
    UnknownOutput(String),
    UnapprovedOutput(String),
    StaleGeneration(String),
    InvalidRotation { output: String, rotation: u16 },
    InvalidScale { output: String, scale: String },
    ScaleNotAllowed { output: String, scale: String },
    FractionalScaleUnsupported { output: String, scale: String },
    RefreshNotAllowed { output: String, refresh_hz: u32 },
    NoPrimary,
    MultiplePrimary,
    Overlap { first: String, second: String },
}

impl LayoutError {
    pub fn reason(&self) -> String {
        match self {
            LayoutError::Empty => "未提供任何输出".into(),
            LayoutError::DuplicateOutput(output) => format!("输出 {output} 重复"),
            LayoutError::UnknownOutput(output) => format!("输出 {output} 不在获准清单"),
            LayoutError::UnapprovedOutput(output) => format!("输出 {output} 未获准使用"),
            LayoutError::StaleGeneration(output) => format!("输出 {output} 已变化，需重新读取"),
            LayoutError::InvalidRotation { output, rotation } => {
                format!("输出 {output} 的旋转 {rotation} 无效")
            }
            LayoutError::InvalidScale { output, scale } => {
                format!("输出 {output} 的缩放 {scale} 无效")
            }
            LayoutError::ScaleNotAllowed { output, scale } => {
                format!("输出 {output} 不支持缩放 {scale}")
            }
            LayoutError::FractionalScaleUnsupported { output, scale } => {
                format!("输出 {output} 仅支持整数缩放，不能使用分数缩放 {scale}")
            }
            LayoutError::RefreshNotAllowed { output, refresh_hz } => {
                format!("输出 {output} 的当前模式不支持 {refresh_hz} Hz")
            }
            LayoutError::NoPrimary => "必须指定一个主屏".into(),
            LayoutError::MultiplePrimary => "只能指定一个主屏".into(),
            LayoutError::Overlap { first, second } => {
                format!("输出 {first} 与 {second} 重叠")
            }
        }
    }
}

impl LayoutCandidate {
    pub fn for_outputs(outputs: &[DisplayOutput], placements: Vec<OutputPlacement>) -> Self {
        Self {
            placements,
            expected_generations: outputs
                .iter()
                .map(|output| (output.id.clone(), output.generation.clone()))
                .collect(),
        }
    }

    pub fn validate(&self, outputs: &[DisplayOutput]) -> Result<Vec<LogicalOutput>, LayoutError> {
        if self.placements.is_empty() {
            return Err(LayoutError::Empty);
        }
        let mut seen = BTreeSet::new();
        let mut primaries = 0usize;
        let mut logical = Vec::new();
        for placement in &self.placements {
            if !seen.insert(placement.output_id.clone()) {
                return Err(LayoutError::DuplicateOutput(placement.output_id.clone()));
            }
            let output = outputs
                .iter()
                .find(|output| output.id == placement.output_id)
                .ok_or_else(|| LayoutError::UnknownOutput(placement.output_id.clone()))?;
            if !output.approved {
                return Err(LayoutError::UnapprovedOutput(placement.output_id.clone()));
            }
            match self.expected_generations.get(&placement.output_id) {
                Some(expected) if expected == &output.generation => {}
                _ => return Err(LayoutError::StaleGeneration(placement.output_id.clone())),
            }
            if !matches!(placement.rotation, 0 | 90 | 180 | 270) {
                return Err(LayoutError::InvalidRotation {
                    output: placement.output_id.clone(),
                    rotation: placement.rotation,
                });
            }
            let (numerator, denominator) =
                parse_scale(&placement.scale).ok_or_else(|| LayoutError::InvalidScale {
                    output: placement.output_id.clone(),
                    scale: placement.scale.clone(),
                })?;
            let fractional = numerator % denominator != 0;
            if fractional && !output.supports_fractional_scale() {
                return Err(LayoutError::FractionalScaleUnsupported {
                    output: placement.output_id.clone(),
                    scale: placement.scale.clone(),
                });
            }
            if !output.allowed_scales.contains(&placement.scale) {
                return Err(LayoutError::ScaleNotAllowed {
                    output: placement.output_id.clone(),
                    scale: placement.scale.clone(),
                });
            }
            if !output.allowed_refresh_hz.contains(&placement.refresh_hz) {
                return Err(LayoutError::RefreshNotAllowed {
                    output: placement.output_id.clone(),
                    refresh_hz: placement.refresh_hz,
                });
            }
            if placement.primary {
                primaries += 1;
            }
            let swapped = matches!(placement.rotation, 90 | 270);
            let (base_width, base_height) = if swapped {
                (output.height, output.width)
            } else {
                (output.width, output.height)
            };
            let width = scaled_dimension(base_width, numerator, denominator);
            let height = scaled_dimension(base_height, numerator, denominator);
            logical.push(LogicalOutput {
                output_id: placement.output_id.clone(),
                x: placement.x,
                y: placement.y,
                width,
                height,
                rotation: placement.rotation,
                scale: placement.scale.clone(),
                refresh_hz: placement.refresh_hz,
                primary: placement.primary,
            });
        }
        if primaries == 0 {
            return Err(LayoutError::NoPrimary);
        }
        if primaries > 1 {
            return Err(LayoutError::MultiplePrimary);
        }
        for (index, first) in logical.iter().enumerate() {
            for second in logical.iter().skip(index + 1) {
                if overlaps(first, second) {
                    return Err(LayoutError::Overlap {
                        first: first.output_id.clone(),
                        second: second.output_id.clone(),
                    });
                }
            }
        }
        logical.sort_by(|left, right| left.output_id.cmp(&right.output_id));
        Ok(logical)
    }

    pub fn presentation(
        &self,
        outputs: &[DisplayOutput],
        observed_at_ms: u64,
    ) -> Result<PresentationSnapshot, LayoutError> {
        let placements = self
            .validate(outputs)?
            .into_iter()
            .map(|logical| PresentationPlacement {
                output_id: logical.output_id,
                x: logical.x,
                y: logical.y,
                width: logical.width,
                height: logical.height,
                scale: logical.scale,
                refresh_hz: logical.refresh_hz,
                primary: logical.primary,
            })
            .collect();
        Ok(PresentationSnapshot {
            observed_at_ms,
            placements,
        })
    }
}

fn overlaps(first: &LogicalOutput, second: &LogicalOutput) -> bool {
    let first_right = i64::from(first.x) + i64::from(first.width);
    let second_right = i64::from(second.x) + i64::from(second.width);
    let first_bottom = i64::from(first.y) + i64::from(first.height);
    let second_bottom = i64::from(second.y) + i64::from(second.height);
    i64::from(first.x) < second_right
        && i64::from(second.x) < first_right
        && i64::from(first.y) < second_bottom
        && i64::from(second.y) < first_bottom
}

pub fn parse_scale(scale: &str) -> Option<(i64, i64)> {
    let (whole, fraction) = match scale.split_once('.') {
        Some((whole, fraction)) => (whole, fraction),
        None => (scale, ""),
    };
    if whole.is_empty() || fraction.len() > 3 {
        return None;
    }
    if !whole.chars().all(|ch| ch.is_ascii_digit())
        || !fraction.chars().all(|ch| ch.is_ascii_digit())
    {
        return None;
    }
    let whole_value: i64 = whole.parse().ok()?;
    if whole_value <= 0 {
        return None;
    }
    let mut padded = fraction.to_string();
    while padded.len() < 3 {
        padded.push('0');
    }
    let fraction_value: i64 = if padded.is_empty() {
        0
    } else {
        padded.parse().ok()?
    };
    let denominator = 1000;
    let numerator = whole_value * denominator + fraction_value;
    if numerator <= 0 {
        return None;
    }
    Some((numerator, denominator))
}

fn is_integer_scale(scale: &str) -> bool {
    parse_scale(scale)
        .map(|(numerator, denominator)| numerator % denominator == 0)
        .unwrap_or(false)
}

fn scaled_dimension(dimension: u32, numerator: i64, denominator: i64) -> u32 {
    let value = i64::from(dimension) * denominator;
    ((value + numerator / 2) / numerator) as u32
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RescuePath {
    pub label: String,
    pub entry: String,
}

impl RescuePath {
    pub fn independent() -> Self {
        Self {
            label: "独立救援入口".into(),
            entry: "不依赖设置窗口的救援入口".into(),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RestoreReason {
    User,
    Timeout,
    Closed,
    Disconnected,
    DeviceChanged,
}

impl RestoreReason {
    pub fn label(self) -> &'static str {
        match self {
            RestoreReason::User => "用户请求恢复",
            RestoreReason::Timeout => "试用到期",
            RestoreReason::Closed => "关闭设置",
            RestoreReason::Disconnected => "后端断开",
            RestoreReason::DeviceChanged => "输出发生变化",
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub enum TrialPhase {
    Idle,
    Preview {
        candidate: LayoutCandidate,
        outputs: Vec<DisplayOutput>,
    },
    Active {
        candidate: LayoutCandidate,
        expected: Vec<PresentationPlacement>,
        baseline: Vec<PresentationPlacement>,
        started_ms: u64,
        deadline_ms: u64,
        rescue: RescuePath,
    },
    Kept {
        candidate: LayoutCandidate,
        expected: Vec<PresentationPlacement>,
        actual: Option<PresentationSnapshot>,
    },
    Restoring {
        reason: RestoreReason,
        baseline: Vec<PresentationPlacement>,
        started_ms: u64,
        rescue: RescuePath,
    },
    Restored {
        baseline: Vec<PresentationPlacement>,
        evidence: PresentationSnapshot,
    },
    RestoreUnproven {
        reason: RestoreReason,
        rescue: RescuePath,
        detail: String,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TrialError {
    NoPreview,
    NotActive,
    Expired,
    NotRestoring,
    InvalidLayout(LayoutError),
}

#[derive(Debug, Clone)]
pub struct DisplayTrial {
    phase: TrialPhase,
}

impl Default for DisplayTrial {
    fn default() -> Self {
        Self::new()
    }
}

impl DisplayTrial {
    pub fn new() -> Self {
        Self {
            phase: TrialPhase::Idle,
        }
    }

    pub fn phase(&self) -> &TrialPhase {
        &self.phase
    }

    /// Validate and hold a candidate locally; no device is written.
    pub fn preview(
        &mut self,
        candidate: LayoutCandidate,
        outputs: &[DisplayOutput],
    ) -> Result<(), TrialError> {
        candidate
            .validate(outputs)
            .map_err(TrialError::InvalidLayout)?;
        self.phase = TrialPhase::Preview {
            candidate,
            outputs: outputs.to_vec(),
        };
        Ok(())
    }

    /// Start the bounded trial. `baseline` is the pre-trial presentation that
    /// a restore must reproduce; `now_ms` must include suspend time.
    pub fn begin_trial(
        &mut self,
        baseline: Vec<PresentationPlacement>,
        now_ms: u64,
        rescue: RescuePath,
    ) -> Result<u64, TrialError> {
        let TrialPhase::Preview { candidate, outputs } = &self.phase else {
            return Err(TrialError::NoPreview);
        };
        let logical = candidate
            .validate(outputs)
            .map_err(TrialError::InvalidLayout)?;
        let changed: BTreeSet<&str> = candidate
            .placements
            .iter()
            .map(|placement| placement.output_id.as_str())
            .collect();
        let mut expected: Vec<PresentationPlacement> = baseline
            .iter()
            .filter(|placement| !changed.contains(placement.output_id.as_str()))
            .cloned()
            .collect();
        expected.extend(logical.into_iter().map(|output| PresentationPlacement {
            output_id: output.output_id,
            x: output.x,
            y: output.y,
            width: output.width,
            height: output.height,
            scale: output.scale,
            refresh_hz: output.refresh_hz,
            primary: output.primary,
        }));
        let candidate = candidate.clone();
        let deadline_ms = now_ms.saturating_add(TRIAL_WINDOW_MS);
        self.phase = TrialPhase::Active {
            candidate,
            expected,
            baseline,
            started_ms: now_ms,
            deadline_ms,
            rescue,
        };
        Ok(deadline_ms)
    }

    /// Explicitly keep the trial. At or after the deadline confirmation is
    /// late and no longer accepted; a restore is requested instead.
    pub fn keep(&mut self, now_ms: u64) -> Result<(), TrialError> {
        let TrialPhase::Active {
            candidate,
            expected,
            deadline_ms,
            started_ms,
            rescue,
            baseline,
        } = &self.phase
        else {
            return Err(TrialError::NotActive);
        };
        if now_ms >= *deadline_ms {
            let reason = RestoreReason::Timeout;
            let baseline = baseline.clone();
            let rescue = rescue.clone();
            let started_ms = *started_ms;
            self.phase = TrialPhase::Restoring {
                reason,
                baseline,
                started_ms,
                rescue,
            };
            return Err(TrialError::Expired);
        }
        let candidate = candidate.clone();
        self.phase = TrialPhase::Kept {
            candidate: candidate.clone(),
            expected: expected.clone(),
            actual: None,
        };
        Ok(())
    }

    /// Confirm the kept presentation against a read-back. Only a snapshot
    /// matching every kept output, logical size, scale and refresh confirms
    /// C-101; a fallback is reported as the actual value instead.
    pub fn confirm_kept(&mut self, actual: PresentationSnapshot) -> bool {
        let TrialPhase::Kept {
            expected,
            actual: stored,
            ..
        } = &mut self.phase
        else {
            return false;
        };
        let matches = normalized(&actual.placements) == normalized(expected);
        *stored = Some(actual);
        matches
    }

    pub fn restore(&mut self, reason: RestoreReason, now_ms: u64) -> Result<(), TrialError> {
        match &self.phase {
            TrialPhase::Preview { .. } => {
                self.phase = TrialPhase::Idle;
                Ok(())
            }
            TrialPhase::Active {
                baseline, rescue, ..
            } => {
                let baseline = baseline.clone();
                let rescue = rescue.clone();
                self.phase = TrialPhase::Restoring {
                    reason,
                    baseline,
                    started_ms: now_ms,
                    rescue,
                };
                Ok(())
            }
            _ => Err(TrialError::NotActive),
        }
    }

    /// Advance a trial clock. Crossing the deadline requests a restore.
    pub fn tick(&mut self, now_ms: u64) -> bool {
        let TrialPhase::Active {
            deadline_ms,
            baseline,
            rescue,
            started_ms,
            ..
        } = &self.phase
        else {
            return false;
        };
        if now_ms >= *deadline_ms {
            let reason = RestoreReason::Timeout;
            let baseline = baseline.clone();
            let rescue = rescue.clone();
            let started_ms = *started_ms;
            self.phase = TrialPhase::Restoring {
                reason,
                baseline,
                started_ms,
                rescue,
            };
            true
        } else {
            false
        }
    }

    /// Closing Settings never keeps a trial (C-8).
    pub fn close_window(&mut self, now_ms: u64) {
        if matches!(self.phase, TrialPhase::Active { .. }) {
            let _ = self.restore(RestoreReason::Closed, now_ms);
        } else if matches!(self.phase, TrialPhase::Preview { .. }) {
            self.phase = TrialPhase::Idle;
        }
    }

    pub fn on_disconnect(&mut self, now_ms: u64) {
        if matches!(self.phase, TrialPhase::Active { .. }) {
            let _ = self.restore(RestoreReason::Disconnected, now_ms);
        }
    }

    pub fn on_output_lost(&mut self, output_id: &str, now_ms: u64) -> bool {
        let TrialPhase::Active { candidate, .. } = &self.phase else {
            return false;
        };
        if candidate
            .placements
            .iter()
            .any(|placement| placement.output_id == output_id)
        {
            let _ = self.restore(RestoreReason::DeviceChanged, now_ms);
            true
        } else {
            false
        }
    }

    /// Only new presentation evidence matching the whole baseline group proves
    /// a restore. Missing or mismatched evidence becomes `RestoreUnproven`.
    pub fn acknowledge_restore(&mut self, evidence: PresentationSnapshot) {
        let TrialPhase::Restoring {
            reason,
            baseline,
            started_ms,
            rescue,
        } = &self.phase
        else {
            return;
        };
        let reason = *reason;
        let rescue = rescue.clone();
        let started_ms = *started_ms;
        let baseline = baseline.clone();
        let fresh = evidence.observed_at_ms > started_ms;
        let matches = fresh
            && normalized(&evidence.placements) == normalized(&baseline)
            && evidence.placements.len() == baseline.len();
        if matches {
            self.phase = TrialPhase::Restored { baseline, evidence };
        } else {
            self.phase = TrialPhase::RestoreUnproven {
                reason,
                rescue,
                detail: if fresh {
                    "回读的布局与试用前不完全一致".into()
                } else {
                    "没有恢复之后的新呈现证据".into()
                },
            };
        }
    }

    /// Backend could not provide presentation evidence at all.
    pub fn report_restore_missing(&mut self, detail: &str) {
        let TrialPhase::Restoring { reason, rescue, .. } = &self.phase else {
            return;
        };
        self.phase = TrialPhase::RestoreUnproven {
            reason: *reason,
            rescue: rescue.clone(),
            detail: detail.to_string(),
        };
    }
}

fn normalized(placements: &[PresentationPlacement]) -> Vec<(String, i32, i32, String, u32, bool)> {
    let mut items: Vec<(String, i32, i32, String, u32, bool)> = placements
        .iter()
        .map(|placement| {
            (
                placement.output_id.clone(),
                placement.x,
                placement.y,
                format!(
                    "{}x{}@{}",
                    placement.width, placement.height, placement.scale
                ),
                placement.refresh_hz,
                placement.primary,
            )
        })
        .collect();
    items.sort();
    items
}

/// Compare two placement sets by geometry the host can verify.
pub fn placements_match(left: &[PresentationPlacement], right: &[PresentationPlacement]) -> bool {
    normalized(left) == normalized(right)
}
