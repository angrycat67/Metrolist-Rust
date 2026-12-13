//! The session is immutable. Never attach cookies to a media or artwork URL.
use crate::{Error, MUSIC_ORIGIN, Result, parse};
use metro_core::Account;
use reqwest::{
    blocking::RequestBuilder,
    header::{AUTHORIZATION, COOKIE, HeaderValue},
};
use serde_json::{Value, json};
use sha1::{Digest, Sha1};
use std::time::{SystemTime, UNIX_EPOCH};

pub(crate) struct Session {
    cookie: HeaderValue,
    sap: String,
    index: String,
    visitor: Option<String>,
    data_sync_id: Option<String>,
    delegated: Option<String>,
}

pub(crate) fn sensitive(s: &str) -> Result<HeaderValue> {
    let mut value = HeaderValue::from_str(s).map_err(|_| Error::Unauthorized)?;
    value.set_sensitive(true);
    Ok(value)
}

fn field<'a>(value: &'a Value, key: &str) -> Option<&'a str> {
    value[key].as_str().map(str::trim).filter(|s| !s.is_empty())
}

impl Session {
    pub(crate) fn visitor(&self) -> Option<&str> {
        self.visitor.as_deref()
    }

    /// The upstream sign-in helper returns JSON. Plain cookie headers select
    /// the default account and must still pass account_menu verification.
    pub(crate) fn parse(input: String) -> Result<Self> {
        let raw = input.trim();
        let payload = if raw.starts_with('{') {
            serde_json::from_str(raw).map_err(|_| Error::Unauthorized)?
        } else {
            Value::Null
        };
        let cookies = if payload.is_null() {
            raw.strip_prefix("Cookie:")
                .or_else(|| raw.strip_prefix("cookie:"))
                .unwrap_or(raw)
                .trim()
        } else {
            field(&payload, "cookie").ok_or(Error::Unauthorized)?
        };
        let sap = ["SAPISID", "__Secure-3PAPISID", "__Secure-1PAPISID"]
            .iter()
            .find_map(|key| {
                cookies.split(';').find_map(|part| {
                    let (name, value) = part.trim().split_once('=')?;
                    (name == *key && !value.is_empty()).then_some(value)
                })
            })
            .ok_or(Error::Unauthorized)?;
        let index = match &payload["authUser"] {
            Value::Null => 0,
            Value::Number(n) => n.as_u64().ok_or(Error::Unauthorized)?,
            Value::String(s) => s.parse::<u64>().map_err(|_| Error::Unauthorized)?,
            _ => return Err(Error::Unauthorized),
        };
        let sync =
            field(&payload, "dataSyncId").and_then(|s| s.split("||").find(|part| !part.is_empty()));
        Ok(Self {
            cookie: sensitive(cookies)?,
            sap: sap.to_owned(),
            index: index.to_string(),
            visitor: field(&payload, "visitorData").map(str::to_owned),
            data_sync_id: sync.map(str::to_owned),
            delegated: field(&payload, "delegatedSessionId").map(str::to_owned),
        })
    }

    pub(crate) fn sign(
        &self,
        mut request: RequestBuilder,
        context: &mut Value,
        page_visitor: Option<&str>,
    ) -> Result<RequestBuilder> {
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_err(|_| Error::Unauthorized)?
            .as_secs();
        let digest = Sha1::digest(format!("{now} {} {MUSIC_ORIGIN}", self.sap));
        let auth = sensitive(&format!("SAPISIDHASH {now}_{digest:x}"))?;
        request = request
            .header(COOKIE, self.cookie.clone())
            .header(AUTHORIZATION, auth)
            .header("X-Goog-AuthUser", &self.index);
        if let Some(visitor) = page_visitor.or(self.visitor()) {
            let header = sensitive(visitor).map_err(|_| Error::Incomplete)?;
            request = request.header("X-Goog-Visitor-Id", header);
            context["client"]["visitorData"] = json!(visitor);
        }
        if let Some(page) = &self.delegated {
            request = request.header("X-Goog-PageId", sensitive(page)?);
        }
        if let Some(sync) = &self.data_sync_id {
            context["user"]["onBehalfOfUser"] = json!(sync);
        }
        Ok(request)
    }

    pub(crate) fn identity(&self, menu: &Value) -> Result<Account> {
        let header = parse::find(menu, "activeAccountHeaderRenderer").ok_or(Error::Incomplete)?;
        let name = parse::text(&header["accountName"]);
        if name.is_empty() {
            return Err(Error::Incomplete);
        }
        let email = parse::text(&header["email"]);
        let handle = parse::text(&header["channelHandle"]);
        let channel_id = field(header, "channelId")
            .or_else(|| {
                header
                    .pointer("/navigationEndpoint/browseEndpoint/browseId")?
                    .as_str()
            })
            .filter(|s| s.starts_with("UC"));
        // Display names and handles are mutable and may be reused. They cannot
        // be the sole key authorizing pending changes after a new login.
        let sync = self.data_sync_id.as_deref().unwrap_or_default();
        let page = self.delegated.as_deref().unwrap_or_default();
        if sync.is_empty()
            && page.is_empty()
            && channel_id.is_none()
            && (email.is_empty() || handle.is_empty())
        {
            return Err(Error::Incomplete);
        }
        let channel = if !handle.is_empty() {
            handle
        } else {
            channel_id.map(str::to_owned).unwrap_or(name)
        };
        let id = format!(
            "{:x}",
            Sha1::digest(format!(
                "ytmusic|{sync}|{page}|{email}|{}",
                channel_id.unwrap_or_default()
            ))
        );
        Ok(Account { id, channel })
    }
}

pub(crate) fn logged_out(root: &Value) -> bool {
    let context = &root["responseContext"];
    if let Some(logged_out) = context["mainAppWebResponseContext"]["loggedOut"].as_bool() {
        return logged_out;
    }
    parse::array(&context["serviceTrackingParams"])
        .iter()
        .any(|service| {
            service["service"] == "GFEEDBACK"
                && parse::array(&service["params"])
                    .iter()
                    .any(|param| param["key"] == "logged_in" && param["value"] == "0")
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn channel_sessions_do_not_share_mutations() {
        let menu = json!({"actions": [{"header": {"activeAccountHeaderRenderer": {
            "accountName": {"runs": [{"text": "Shared name"}]},
            "channelHandle": {"simpleText": "@channel"}
        }}}]});
        let account = |key: &str| {
            let input =
                json!({"cookie":"__Secure-3PAPISID=synthetic", "dataSyncId": key, "authUser": 1});
            Session::parse(input.to_string())
                .unwrap()
                .identity(&menu)
                .unwrap()
        };
        assert_ne!(account("first||owner"), account("second||owner"));
        assert_eq!(account("first||owner"), account("first"));
        assert!(
            Session::parse("SAPISID=synthetic".into())
                .unwrap()
                .identity(&menu)
                .is_err()
        );
        assert!(Session::parse("SAPISID=synthetic\r\nExtra: invalid".into()).is_err());
    }
}
