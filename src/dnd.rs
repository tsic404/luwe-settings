//! Weekly Do Not Disturb plan (C-120).
//!
//! One value holds exactly four logical fields, is validated as a whole and is
//! stored per save scope. Disabling keeps weekdays and times; clearing removes
//! the plan. No timezone or "currently active reason" is stored.

use std::collections::BTreeSet;

use serde_json::{Map, Value as Json};

pub const MINUTE_LIMIT: u16 = 1439;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DndError {
    NotAnObject,
    MissingField(&'static str),
    UnknownField(String),
    WrongType(&'static str),
    InvalidWeekday(i64),
    InvalidMinute(i64),
    EmptyWeekdays,
    EqualTimes,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DndPlan {
    pub enabled: bool,
    /// Canonical read-back: weekdays 1..=7, ascending and without duplicates.
    pub start_weekdays: Vec<u8>,
    pub start_minute: u16,
    pub end_minute: u16,
}

impl DndPlan {
    pub fn new(
        enabled: bool,
        weekdays: impl IntoIterator<Item = u8>,
        start_minute: u16,
        end_minute: u16,
    ) -> Result<Self, DndError> {
        let mut set = BTreeSet::new();
        for weekday in weekdays {
            if !(1..=7).contains(&weekday) {
                return Err(DndError::InvalidWeekday(i64::from(weekday)));
            }
            set.insert(weekday);
        }
        let plan = Self {
            enabled,
            start_weekdays: set.into_iter().collect(),
            start_minute,
            end_minute,
        };
        plan.validate()?;
        Ok(plan)
    }

    pub fn validate(&self) -> Result<(), DndError> {
        if self.start_minute > MINUTE_LIMIT {
            return Err(DndError::InvalidMinute(i64::from(self.start_minute)));
        }
        if self.end_minute > MINUTE_LIMIT {
            return Err(DndError::InvalidMinute(i64::from(self.end_minute)));
        }
        if self.start_minute == self.end_minute {
            return Err(DndError::EqualTimes);
        }
        if self.enabled && self.start_weekdays.is_empty() {
            return Err(DndError::EmptyWeekdays);
        }
        if self
            .start_weekdays
            .iter()
            .any(|weekday| !(1..=7).contains(weekday))
        {
            return Err(DndError::InvalidWeekday(
                self.start_weekdays
                    .iter()
                    .copied()
                    .find(|weekday| !(1..=7).contains(weekday))
                    .map(i64::from)
                    .unwrap_or(1),
            ));
        }
        Ok(())
    }

    /// Parses a stored plan. `null` means "no plan"; an object must carry the
    /// four logical fields and nothing else.
    pub fn from_json(value: &Json) -> Result<Option<Self>, DndError> {
        if value.is_null() {
            return Ok(None);
        }
        let object = value.as_object().ok_or(DndError::NotAnObject)?;
        for key in object.keys() {
            if !matches!(
                key.as_str(),
                "enabled" | "start_weekdays" | "start_minute" | "end_minute"
            ) {
                return Err(DndError::UnknownField(key.clone()));
            }
        }
        let enabled = object
            .get("enabled")
            .ok_or(DndError::MissingField("enabled"))?
            .as_bool()
            .ok_or(DndError::WrongType("enabled"))?;
        let weekdays = object
            .get("start_weekdays")
            .ok_or(DndError::MissingField("start_weekdays"))?
            .as_array()
            .ok_or(DndError::WrongType("start_weekdays"))?;
        let mut parsed_weekdays = Vec::new();
        for item in weekdays {
            let weekday = item.as_i64().ok_or(DndError::WrongType("start_weekdays"))?;
            if !(1..=7).contains(&weekday) {
                return Err(DndError::InvalidWeekday(weekday));
            }
            parsed_weekdays.push(weekday as u8);
        }
        let start_minute = integer_field(object, "start_minute")?;
        if !(0..=i64::from(MINUTE_LIMIT)).contains(&start_minute) {
            return Err(DndError::InvalidMinute(start_minute));
        }
        let end_minute = integer_field(object, "end_minute")?;
        if !(0..=i64::from(MINUTE_LIMIT)).contains(&end_minute) {
            return Err(DndError::InvalidMinute(end_minute));
        }
        Ok(Some(Self::new(
            enabled,
            parsed_weekdays,
            start_minute as u16,
            end_minute as u16,
        )?))
    }

    pub fn to_json(&self) -> Json {
        let mut map = Map::new();
        map.insert("enabled".into(), Json::Bool(self.enabled));
        map.insert(
            "start_weekdays".into(),
            Json::Array(
                self.start_weekdays
                    .iter()
                    .map(|weekday| Json::from(*weekday))
                    .collect(),
            ),
        );
        map.insert("start_minute".into(), Json::from(self.start_minute));
        map.insert("end_minute".into(), Json::from(self.end_minute));
        Json::Object(map)
    }

    /// Whether this plan suppresses a banner at a local weekday/minute.
    /// `weekday` is 1 (Monday) through 7 (Sunday). Intervals are
    /// `[start, end)` and cross midnight when `start > end`.
    pub fn is_active_on(&self, weekday: u8, minute: u16) -> bool {
        if !self.enabled || !(1..=7).contains(&weekday) || minute > MINUTE_LIMIT {
            return false;
        }
        if self.start_minute < self.end_minute {
            self.start_weekdays.contains(&weekday)
                && minute >= self.start_minute
                && minute < self.end_minute
        } else {
            (self.start_weekdays.contains(&weekday) && minute >= self.start_minute)
                || (self.start_weekdays.contains(&previous_weekday(weekday))
                    && minute < self.end_minute)
        }
    }
}

fn integer_field(object: &Map<String, Json>, key: &'static str) -> Result<i64, DndError> {
    object
        .get(key)
        .ok_or(DndError::MissingField(key))?
        .as_i64()
        .ok_or(DndError::WrongType(key))
}

fn previous_weekday(weekday: u8) -> u8 {
    if weekday == 1 {
        7
    } else {
        weekday - 1
    }
}

/// Why DND is currently on or off, as confirmed by Shell (C-120).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DndReason {
    Manual,
    Schedule,
    ManualAndSchedule,
    Off,
    Unconfirmed,
}

impl DndReason {
    pub fn label(self) -> &'static str {
        match self {
            DndReason::Manual => "手动勿扰",
            DndReason::Schedule => "按计划生效",
            DndReason::ManualAndSchedule => "手动与计划均生效",
            DndReason::Off => "未启用",
            DndReason::Unconfirmed => "未确认",
        }
    }
}

/// C-120: manual and plan either one suppresses banners; unknown is never
/// treated as off.
pub fn effective_reason(
    plan: Option<&DndPlan>,
    manual: bool,
    weekday: u8,
    minute: u16,
) -> DndReason {
    let scheduled = plan
        .map(|plan| plan.is_active_on(weekday, minute))
        .unwrap_or(false);
    match (manual, scheduled) {
        (true, true) => DndReason::ManualAndSchedule,
        (true, false) => DndReason::Manual,
        (false, true) => DndReason::Schedule,
        (false, false) => DndReason::Off,
    }
}
