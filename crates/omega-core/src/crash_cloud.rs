use std::time::Duration;

const MAX_RESPONSE_BYTES: usize = 24 * 1024;
const DEFAULT_MODEL: &str = "gemini-3.5-flash-lite";

/// Include only known markers. Arbitrary log text can contain credentials or instructions.
pub fn shareable_signals(log: &str, report: &str) -> String {
    let known = [
        "UnsupportedClassVersionError",
        "OutOfMemoryError: Java heap space",
        "OutOfMemoryError: Metaspace",
        "Duplicate mods found",
        "ModResolutionException",
        "Missing or unsupported mandatory dependencies",
        "Mixin apply failed",
        "NoClassDefFoundError",
        "NoSuchMethodError",
        "ClassNotFoundException",
        "UnsatisfiedLinkError",
        "GLFW error",
        "EXCEPTION_ACCESS_VIOLATION",
        "IndexOutOfBoundsException",
        "NullPointerException",
        "AccessDeniedException",
    ];
    let mut signals: Vec<_> = known
        .into_iter()
        .filter(|marker| log.contains(marker) || report.contains(marker))
        .collect();
    if report
        .lines()
        .chain(log.lines())
        .any(crate::crash_diagnosis::missing_fabric_api)
    {
        signals.push("Fabric API missing");
    }
    for line in report.lines().chain(log.lines()) {
        let Some((_, cause)) = line.split_once("Caused by: ") else {
            continue;
        };
        let name = cause
            .split(|c: char| c.is_whitespace() || c == ':')
            .next()
            .unwrap_or_default();
        if name.len() <= 128
            && [
                "java.",
                "javax.",
                "net.minecraft.",
                "net.fabricmc.",
                "net.minecraftforge.",
                "org.spongepowered.asm.",
            ]
            .iter()
            .any(|prefix| name.starts_with(prefix))
            && name
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || b"_.$".contains(&byte))
            && !signals.contains(&name)
        {
            signals.push(name);
            if signals.len() >= 20 {
                break;
            }
        }
    }
    signals.join("\n")
}

#[derive(Debug, PartialEq, Eq, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Action {
    InstallDependency,
    IncreaseHeap,
}

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Answer {
    pub advice: String,
    pub action: Option<Action>,
    pub dependency_id: Option<String>,
}

pub enum AskError {
    ExpiredToken,
    Other(String),
}

impl From<String> for AskError {
    fn from(message: String) -> Self {
        Self::Other(message)
    }
}

impl From<&str> for AskError {
    fn from(message: &str) -> Self {
        Self::Other(message.into())
    }
}

impl AskError {
    pub fn message(self) -> String {
        match self {
            Self::ExpiredToken => {
                "Google rejected the access token. Sign in again from Gemini settings.".into()
            }
            Self::Other(message) => message,
        }
    }
}

pub async fn ask_gemini(
    access_token: &str,
    project: &str,
    signals: &str,
    language: &str,
) -> Result<Answer, AskError> {
    let language = match language {
        "ru" => "Russian",
        "uk" => "Ukrainian",
        _ => "English",
    };
    let client = reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .timeout(Duration::from_secs(20))
        .build()
        .map_err(|_| "Could not create the Gemini connection")?;
    let mut response = client
        .post(format!("https://generativelanguage.googleapis.com/v1beta/models/{DEFAULT_MODEL}:generateContent"))
        .bearer_auth(access_token)
        .header("x-goog-user-project", project)
        .json(&serde_json::json!({
            "systemInstruction": {"parts": [{"text": format!(
                "Explain what these Minecraft crash markers could indicate in {language}. Give at most three brief troubleshooting suggestions. Be explicit about uncertainty. Do not provide commands, downloads or links. Return JSON with advice and an optional action. Use install_dependency and set dependency_id to the supplied missing mod ID, increase_heap only for Java heap exhaustion, and null when neither applies."
            )}]},
            "contents": [{"parts": [{"text": signals}]}],
            "generationConfig": {"maxOutputTokens": 512, "responseMimeType": "application/json",
                "responseJsonSchema": {
                    "type": "object",
                    "required": ["advice", "action", "dependency_id"],
                    "properties": {
                        "advice": {"type": "string"},
                        "action": {"anyOf": [
                            {"type": "string", "enum": ["install_dependency", "increase_heap"]},
                            {"type": "null"}
                        ]},
                        "dependency_id": {"anyOf": [{"type": "string"}, {"type": "null"}]}
                    }
                },
                "thinkingConfig": {"thinkingLevel": "MINIMAL"}}
        }))
        .send().await.map_err(|_| "Gemini could not be reached or timed out")?;
    if response.status() == reqwest::StatusCode::UNAUTHORIZED {
        return Err(AskError::ExpiredToken);
    }
    if response.status() == reqwest::StatusCode::TOO_MANY_REQUESTS {
        return Err("Gemini request limit reached".into());
    }
    if response.status() == reqwest::StatusCode::FORBIDDEN {
        return Err("Google denied Gemini API access for this account or quota project.".into());
    }
    if !response.status().is_success() {
        return Err(format!("Gemini returned HTTP {}", response.status().as_u16()).into());
    }
    let mut bytes = Vec::new();
    while let Some(chunk) = response
        .chunk()
        .await
        .map_err(|_| "Gemini response was interrupted")?
    {
        if bytes.len().saturating_add(chunk.len()) > MAX_RESPONSE_BYTES {
            return Err("Gemini response exceeded the size limit".into());
        }
        bytes.extend_from_slice(&chunk);
    }
    parse_response(&bytes).map_err(Into::into)
}

fn parse_response(bytes: &[u8]) -> Result<Answer, String> {
    let body: serde_json::Value =
        serde_json::from_slice(bytes).map_err(|_| "Invalid Gemini response")?;
    let text = body
        .pointer("/candidates/0/content/parts/0/text")
        .and_then(serde_json::Value::as_str)
        .ok_or("Gemini returned no advice")?;
    let answer: Answer = serde_json::from_str(text).map_err(|_| "Invalid Gemini advice")?;
    if answer.advice.trim().is_empty() || answer.advice.len() > 4096 {
        return Err("Invalid Gemini advice length".into());
    }
    Ok(answer)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shares_only_constant_markers_and_parses_only_advice() {
        assert_eq!(
            shareable_signals(
                "java.lang.NoSuchMethodError at /home/player token=secret",
                ""
            ),
            "NoSuchMethodError"
        );
        let response = serde_json::json!({"candidates": [{"content": {"parts": [{"text": "{\"advice\":\"Check mod versions\"}"}]}}]});
        assert_eq!(
            parse_response(response.to_string().as_bytes())
                .unwrap()
                .advice,
            "Check mod versions"
        );
        let response = serde_json::json!({"candidates": [{"content": {"parts": [{"text":
            "{\"advice\":\"Install the dependency\",\"action\":\"install_dependency\",\"dependency_id\":\"architectury\"}"
        }]}}]});
        let answer = parse_response(response.to_string().as_bytes()).unwrap();
        assert_eq!(answer.action, Some(Action::InstallDependency));
        assert_eq!(answer.dependency_id.as_deref(), Some("architectury"));
        assert!(parse_response(b"{}").is_err());
    }
}
