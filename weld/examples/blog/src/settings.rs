//! The remaining env processors: `float`, `json`, `csv`, `base64`, `file`, `resolve`,
//! `trim`, `enum`, `url` and `query_string` (combined with `default`).

use std::collections::BTreeMap;
use weld::env::Url;
use weld::service;

/// A type for `enum:`: anything implementing `FromStr`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LogLevel {
    Debug,
    Info,
    Error,
}

impl std::str::FromStr for LogLevel {
    type Err = String;
    fn from_str(s: &str) -> Result<Self, String> {
        match s {
            "debug" => Ok(LogLevel::Debug),
            "info" => Ok(LogLevel::Info),
            "error" => Ok(LogLevel::Error),
            other => Err(format!("unknown level {other}")),
        }
    }
}

#[derive(Debug, Clone, PartialEq, serde::Deserialize)]
pub struct FeatureFlags {
    pub comments: bool,
    pub max_tags: u8,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Settings {
    pub ratio: f64,
    pub flags: FeatureFlags,
    pub admins: Vec<String>,
    pub api_token: String,
    pub motd: String,
    pub log_path: String,
    pub level: LogLevel,
    pub database: Url,
    pub tracking: BTreeMap<String, String>,
}

#[service]
impl Settings {
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        #[env("float:default:settings.ratio:BLOG_RATIO")] ratio: f64,
        #[env("json:default:settings.flags:BLOG_FLAGS")] flags: FeatureFlags,
        #[env("csv:default:settings.admins:BLOG_ADMINS")] admins: Vec<String>,
        #[env("base64:default:settings.token:BLOG_API_TOKEN")] api_token: String,
        #[env("trim:file:default:settings.motd_file:BLOG_MOTD_FILE")] motd: String,
        #[env("resolve:default:settings.log_path:BLOG_LOG_PATH")] log_path: String,
        #[env("enum:LogLevel:default:settings.level:BLOG_LOG_LEVEL")] level: LogLevel,
        #[env("url:default:settings.database:BLOG_DATABASE_URL")] database: Url,
        #[env("query_string:default:settings.tracking:BLOG_TRACKING")] tracking: BTreeMap<
            String,
            String,
        >,
    ) -> Self {
        Settings {
            ratio,
            flags,
            admins,
            api_token,
            motd,
            log_path,
            level,
            database,
            tracking,
        }
    }
}
