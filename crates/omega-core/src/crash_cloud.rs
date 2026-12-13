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
    known
        .into_iter()
        .filter(|marker| log.contains(marker) || report.contains(marker))
        .collect::<Vec<_>>()
        .join("\n")
}

pub async fn ask_gemini(key: &str, signals: &str, language: &str) -> Result<String, String> {
    let key = key.trim();
    if key.is_empty() || key.len() > 512 || key.chars().any(char::is_whitespace) {
        return Err("An API key from Google AI Studio is required".into());
    }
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
        .header("x-goog-api-key", key)
        .json(&serde_json::json!({
            "systemInstruction": {"parts": [{"text": format!(
                "Explain what these Minecraft crash markers could indicate in {language}. Give at most three brief troubleshooting suggestions. Be explicit about uncertainty. Do not provide commands, downloads or links. Return JSON with one string key named advice."
            )}]},
            "contents": [{"parts": [{"text": signals}]}],
            "generationConfig": {"maxOutputTokens": 512, "responseMimeType": "application/json",
                "thinkingConfig": {"thinkingLevel": "MINIMAL"}}
        }))
        .send().await.map_err(|_| "Gemini could not be reached or timed out")?;
    if response.status() == reqwest::StatusCode::TOO_MANY_REQUESTS {
        return Err("Gemini request limit reached".into());
    }
    if !response.status().is_success() {
        return Err(format!(
            "Gemini returned HTTP {}",
            response.status().as_u16()
        ));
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
    parse_response(&bytes)
}

fn parse_response(bytes: &[u8]) -> Result<String, String> {
    #[derive(serde::Deserialize)]
    #[serde(deny_unknown_fields)]
    struct Answer {
        advice: String,
    }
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
    Ok(answer.advice)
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
            parse_response(response.to_string().as_bytes()).unwrap(),
            "Check mod versions"
        );
        assert!(parse_response(b"{}").is_err());
    }
}
