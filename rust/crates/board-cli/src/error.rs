use std::fmt;

use serde_json::json;

#[derive(Debug, Clone)]
pub struct CliError {
    pub exit_code: i32,
    pub code: String,
    pub message: String,
    pub hint: Option<String>,
}

impl CliError {
    pub fn usage(message: impl Into<String>) -> Self {
        Self {
            exit_code: 2,
            code: "usage_error".to_string(),
            message: message.into(),
            hint: None,
        }
    }

    pub fn runtime(code: impl Into<String>, message: impl Into<String>) -> Self {
        Self {
            exit_code: 1,
            code: code.into(),
            message: message.into(),
            hint: None,
        }
    }

    pub fn timeout(message: impl Into<String>) -> Self {
        Self {
            exit_code: 1,
            code: "timeout".to_string(),
            message: message.into(),
            hint: None,
        }
    }

    pub fn http(status: u16, code: impl Into<String>, message: impl Into<String>) -> Self {
        let code = code.into();
        let hint = match (status, code.as_str()) {
            (401, _) => Some("pass --token or set BOARD_TOKEN".to_string()),
            _ => None,
        };
        Self {
            exit_code: 1,
            code,
            message: message.into(),
            hint,
        }
    }

    pub fn with_hint(mut self, hint: impl Into<String>) -> Self {
        self.hint = Some(hint.into());
        self
    }

    pub fn format_stderr(&self, json_mode: bool) -> String {
        if json_mode {
            let mut err = json!({
                "code": self.code,
                "message": self.message,
            });
            if let Some(hint) = &self.hint {
                err["hint"] = json!(hint);
            }
            json!({ "error": err }).to_string()
        } else if let Some(hint) = &self.hint {
            format!("error: {}\n\n  {}", self.message, hint)
        } else {
            format!("error: {}", self.message)
        }
    }
}

impl fmt::Display for CliError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.message)
    }
}

impl std::error::Error for CliError {}

impl From<reqwest::Error> for CliError {
    fn from(err: reqwest::Error) -> Self {
        if err.is_timeout() {
            Self::timeout(format!("request timed out: {err}"))
        } else {
            Self::runtime("connection_error", format!("request failed: {err}"))
        }
    }
}

impl From<serde_json::Error> for CliError {
    fn from(err: serde_json::Error) -> Self {
        Self::runtime("invalid_json", format!("failed to parse JSON response: {err}"))
    }
}
