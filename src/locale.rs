//! Regional preview formatting through `luwe-sdk-locale` (C-7).
//!
//! Settings never formats with the host locale or writes the system clock.
//! Every preview is built from an explicit `LocaleContext`; an unknown
//! timezone or invalid language is rejected before any preference changes.

use luwe_sdk_locale::{
    DateStyle, Decimal, Instant, Library, LocaleContext, NumberStyle, TimeStyle,
};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RegionalSettings {
    pub languages: Vec<String>,
    pub region: String,
    pub time_zone: String,
    pub hour_cycle: String,
    pub date_style: String,
}

impl Default for RegionalSettings {
    fn default() -> Self {
        Self {
            languages: vec!["zh-Hans".into()],
            region: "CN".into(),
            time_zone: "Asia/Shanghai".into(),
            hour_cycle: "h23".into(),
            date_style: "short".into(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RegionalSample {
    pub number: String,
    pub date_time: String,
    pub language: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RegionalError {
    Unavailable(String),
    Invalid(String),
}

impl RegionalError {
    pub fn reason(&self) -> String {
        match self {
            RegionalError::Unavailable(reason) | RegionalError::Invalid(reason) => reason.clone(),
        }
    }
}

pub trait RegionalFormatter: Send {
    fn validate(&self, settings: &RegionalSettings) -> Result<(), RegionalError>;
    fn sample(
        &self,
        settings: &RegionalSettings,
        instant_rfc3339: &str,
    ) -> Result<RegionalSample, RegionalError>;
}

/// Production formatter backed by the verified CLDR/tzdb packs under
/// `/usr/share/luwe-sdk/data`.
pub struct SdkFormatter;

impl SdkFormatter {
    fn context(settings: &RegionalSettings) -> Result<LocaleContext, RegionalError> {
        let versions = Library::version();
        let cldr = versions
            .cldr_versions
            .last()
            .cloned()
            .ok_or_else(|| RegionalError::Unavailable("未找到可用的 CLDR 数据版本".into()))?;
        let tzdb = versions
            .tzdb_versions
            .last()
            .cloned()
            .ok_or_else(|| RegionalError::Unavailable("未找到可用的时区数据版本".into()))?;
        let languages: Vec<&str> = settings.languages.iter().map(String::as_str).collect();
        LocaleContext::create(
            &languages,
            &settings.region,
            &settings.time_zone,
            &settings.hour_cycle,
            &cldr,
            &tzdb,
        )
        .map_err(|error| RegionalError::Invalid(error.to_string()))
    }

    fn date_style(value: &str) -> Result<DateStyle, RegionalError> {
        match value {
            "short" => Ok(DateStyle::Short),
            "medium" => Ok(DateStyle::Medium),
            "long" => Ok(DateStyle::Long),
            "full" => Ok(DateStyle::Full),
            other => Err(RegionalError::Invalid(format!("未知日期格式 {other}"))),
        }
    }
}

impl RegionalFormatter for SdkFormatter {
    fn validate(&self, settings: &RegionalSettings) -> Result<(), RegionalError> {
        Self::date_style(&settings.date_style)?;
        Self::context(settings).map(|_| ())
    }

    fn sample(
        &self,
        settings: &RegionalSettings,
        instant_rfc3339: &str,
    ) -> Result<RegionalSample, RegionalError> {
        let context = Self::context(settings)?;
        let instant = Instant::parse(instant_rfc3339)
            .map_err(|error| RegionalError::Invalid(error.to_string()))?;
        let decimal = Decimal::parse("12345.67")
            .map_err(|error| RegionalError::Invalid(error.to_string()))?;
        let number = context
            .format_number(&decimal, NumberStyle::Decimal, 2, None)
            .map_err(|error| RegionalError::Invalid(error.to_string()))?;
        let date_time = context
            .format_date_time(
                &instant,
                Self::date_style(&settings.date_style)?,
                TimeStyle::Short,
            )
            .map_err(|error| RegionalError::Invalid(error.to_string()))?;
        Ok(RegionalSample {
            number: number.text,
            date_time: date_time.text,
            language: number.language,
        })
    }
}
