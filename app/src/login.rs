use anyhow::{Result, bail, ensure};
use serde_json::{Value, json};

fn verify_browser_origin(value: &str) -> Result<()> {
    ensure!(
        value.trim().trim_end_matches('/') == "https://music.youtube.com",
        "Copy the request headers from YouTube Music at music.youtube.com."
    );
    Ok(())
}

/// Convert an explicitly pasted session into the same format as the Google window.
pub(crate) fn token_credentials(input: &str) -> Result<String> {
    let input = input.trim().trim_start_matches('\u{feff}').trim();
    ensure!(
        !input.is_empty() && input.len() <= 64 * 1024,
        "Paste a YouTube Music token of at most 64 KiB."
    );
    if input.starts_with('{') {
        let data: Value = serde_json::from_str(input)
            .map_err(|_| anyhow::anyhow!("The session JSON is incomplete or invalid."))?;
        let get = |name: &str, header: &str| -> &Value {
            data.get(name)
                .or_else(|| {
                    data.as_object()?
                        .iter()
                        .find(|(key, _)| key.eq_ignore_ascii_case(header))
                        .map(|(_, value)| value)
                })
                .unwrap_or(&Value::Null)
        };
        let cookie = get("cookie", "Cookie");
        for name in ["Origin", "X-Origin"] {
            if let Some(value) = get(name, name).as_str() {
                verify_browser_origin(value)?;
            }
        }
        ensure!(
            cookie.is_string(),
            "The session JSON needs a YouTube Music cookie."
        );
        return Ok(json!({
            "cookie": cookie, "authUser": get("authUser", "X-Goog-AuthUser"),
            "visitorData": get("visitorData", "X-Goog-Visitor-Id"), "dataSyncId": data["dataSyncId"],
            "delegatedSessionId": get("delegatedSessionId", "X-Goog-PageId")
        })
        .to_string());
    }

    let mut cookie = String::new();
    let mut visitor = String::new();
    let mut sync = String::new();
    let mut index = String::new();
    let mut delegated = String::new();
    if input.starts_with("***") {
        let mut continuation: Option<&mut String> = None;
        for line in input.lines().map(str::trim).filter(|line| !line.is_empty()) {
            if let Some((label, value)) = line.strip_prefix("***").and_then(|s| s.split_once("***"))
            {
                let value = value.trim_start().strip_prefix('=').unwrap_or(value).trim();
                continuation = match label.to_ascii_uppercase().as_str() {
                    "INNERTUBE COOKIE" => Some(&mut cookie),
                    "VISITOR DATA" => Some(&mut visitor),
                    "DATASYNC ID" => Some(&mut sync),
                    "AUTH USER" => Some(&mut index),
                    "DELEGATED SESSION ID" => Some(&mut delegated),
                    _ => None,
                };
                if let Some(field) = continuation.as_mut() {
                    field.clear();
                    field.push_str(value);
                }
            } else if let Some(field) = continuation.as_mut() {
                field.push_str(line);
            }
        }
    } else {
        // Accept a Cookie header or named fields copied with it. Ignore all
        // caller-supplied URLs, auth signatures and unrelated HTTP headers.
        for line in input.lines().map(str::trim) {
            let Some((name, value)) = line.split_once(':') else {
                continue;
            };
            let value = value.trim().to_owned();
            match name.to_ascii_lowercase().as_str() {
                "cookie" => cookie = value,
                "x-goog-authuser" => index = value,
                "x-goog-visitor-id" => visitor = value,
                "x-goog-pageid" => delegated = value,
                "origin" | "x-origin" => verify_browser_origin(&value)?,
                _ => (),
            }
        }
        if cookie.is_empty() && !input.contains(['\r', '\n']) && input.contains('=') {
            cookie = input.to_owned();
        }
    }
    if cookie.is_empty() {
        bail!("Paste a Metrolist Advanced Login token or a YouTube Music Cookie header.");
    }
    let auth_user = if index.is_empty() {
        0
    } else {
        index
            .parse::<u32>()
            .map_err(|_| anyhow::anyhow!("The token's account index must be a number."))?
    };
    Ok(json!({
        "cookie": cookie, "visitorData": visitor, "dataSyncId": sync,
        "authUser": auth_user, "delegatedSessionId": delegated
    })
    .to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn metrolist_export_keeps_the_selected_account() {
        let token = "  ***INNERTUBE COOKIE*** =SID=synthetic; SAPISID=synthetic\r\n\
                     ***VISITOR DATA*** =abc-\r\n123\r\n***DATASYNC ID*** =channel||user\r\n\
                     ***AUTH USER*** =2\r\n***ACCOUNT NAME*** =Unverified";
        let value: Value = serde_json::from_str(&token_credentials(token).unwrap()).unwrap();
        assert_eq!(value["visitorData"], "abc-123");
        assert_eq!(value["authUser"], 2);
        assert_eq!(value["dataSyncId"], "channel||user");
        assert!(!value.to_string().contains("Unverified"));
        assert!(metro_youtube::Youtube::new(Some(value.to_string())).is_ok());
    }

    #[test]
    fn token_formats_reject_missing_cookie_or_invalid_selector() {
        for token in [
            "SAPISID=synthetic; SID=test",
            "Cookie: SAPISID=synthetic\r\nX-Goog-AuthUser: 1",
            r#"{"cookie":"SAPISID=synthetic","authUser":"1"}"#,
        ] {
            assert!(metro_youtube::Youtube::new(Some(token_credentials(token).unwrap())).is_ok());
        }
        assert!(token_credentials(r#"{"access_token":"example"}"#).is_err());
        assert!(token_credentials("***VISITOR DATA*** =synthetic").is_err());
        assert!(token_credentials("Cookie: SAPISID=synthetic\nX-Goog-AuthUser: wrong").is_err());
    }

    #[test]
    fn browser_header_json_preserves_the_account_index() {
        let input = r#"{
            "Cookie":"SAPISID=synthetic", "X-Goog-AuthUser":"3",
            "X-Goog-Visitor-Id":"visitor", "Origin":"https://music.youtube.com"
        }"#;
        let data: Value = serde_json::from_str(&token_credentials(input).unwrap()).unwrap();
        assert_eq!(data["authUser"], "3");
        assert_eq!(data["visitorData"], "visitor");
        assert_eq!(data["cookie"], "SAPISID=synthetic");
        assert!(data.get("Origin").is_none());
        assert!(metro_youtube::Youtube::new(Some(data.to_string())).is_ok());
        assert!(
            token_credentials(
                r#"{"Cookie":"SAPISID=synthetic","origin":"https://example.invalid"}"#
            )
            .is_err()
        );
        assert!(
            token_credentials("Cookie: SAPISID=synthetic\nOrigin: https://example.invalid")
                .is_err()
        );
    }
}
