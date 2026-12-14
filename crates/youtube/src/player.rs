//! Only direct, HTTPS audio formats supported by the native decoder.
//! Client profiles follow the InnerTubeX version pinned by gradle.properties.
use crate::{Error, MUSIC_ORIGIN, Result, Youtube, parse};
use reqwest::{
    Url,
    header::{ACCEPT_ENCODING, CONTENT_RANGE, LOCATION, ORIGIN, RANGE, USER_AGENT},
};
use serde_json::{Value, json};
use std::{io::Read, time::Duration};

#[derive(Clone, Copy, Debug)]
pub(crate) enum Profile {
    Music,
    VisionOs,
    Ios,
}

impl Profile {
    pub fn origin(self) -> &'static str {
        if matches!(self, Self::Ios) {
            "https://www.youtube.com"
        } else {
            MUSIC_ORIGIN
        }
    }

    pub fn user_agent(self) -> &'static str {
        match self {
            Self::Music => {
                "Mozilla/5.0 (Windows NT 10.0; Win64; x64; rv:140.0) Gecko/20100101 Firefox/140.0"
            }
            Self::VisionOs => {
                "Mozilla/5.0 (Macintosh; Intel Mac OS X 14_6) AppleWebKit/605.1.15 (KHTML, like Gecko) Version/17.5 Safari/605.1.15"
            }
            Self::Ios => {
                "com.google.ios.youtube/21.26.4 (iPhone16,2; U; CPU iOS 18_3_2 like Mac OS X;)"
            }
        }
    }

    pub fn context(self) -> (&'static str, &'static str, Value) {
        match self {
            Self::Music => ("67", "1.20260707.12.00", json!({"clientName": "WEB_REMIX"})),
            Self::VisionOs => (
                "101",
                "0.1",
                json!({
                    "clientName": "VISIONOS", "platform": "MOBILE",
                    "deviceMake": "Apple", "deviceModel": "RealityDevice14,1",
                    "osName": "VISION_OS", "osVersion": "1.3"
                }),
            ),
            Self::Ios => (
                "5",
                "21.26.4",
                json!({
                    "clientName": "IOS", "userAgent": self.user_agent(),
                    "deviceMake": "Apple", "deviceModel": "iPhone16,2",
                    "osName": "iPhone", "osVersion": "18.3.2.22D82"
                }),
            ),
        }
    }
}

fn media_url(url: &Url) -> bool {
    url.scheme() == "https"
        && url
            .host_str()
            .is_some_and(|name| name.ends_with(".googlevideo.com"))
        && url.port().is_none()
        && url.username().is_empty()
        && url.password().is_none()
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AudioFormat {
    Automatic,
    Saver,
    Highest,
    Opus,
    Aac,
}

fn best_audio<'a>(response: &'a Value, id: &str, wanted: AudioFormat) -> Option<&'a str> {
    if response["playabilityStatus"]["status"] != "OK" || response["videoDetails"]["videoId"] != id
    {
        return None;
    }
    parse::array(&response["streamingData"]["adaptiveFormats"])
        .iter()
        .filter_map(|format| {
            if format.get("drmFamilies").is_some() || format.get("drmTrackType").is_some() {
                return None;
            }
            let mime = format["mimeType"].as_str()?;
            let aac = mime.starts_with("audio/mp4") && mime.contains("mp4a");
            if !(aac || mime.starts_with("audio/webm") && mime.contains("opus")) {
                return None;
            }
            if (wanted == AudioFormat::Opus && aac) || (wanted == AudioFormat::Aac && !aac) {
                return None;
            }
            let url = format["url"].as_str()?;
            let parsed = Url::parse(url).ok()?;
            if !media_url(&parsed) {
                return None;
            }
            let bitrate = format["bitrate"].as_u64().unwrap_or_default();
            let rank = match wanted {
                AudioFormat::Saver => (bitrate > 0, u64::MAX - bitrate),
                AudioFormat::Highest => (true, bitrate),
                _ => (!aac, bitrate),
            };
            Some((rank, url))
        })
        .max_by_key(|(priority, _)| *priority)
        .map(|(_, url)| url)
}

impl Youtube {
    pub fn stream(&self, id: &str) -> Result<String> {
        self.stream_with_agent(id).map(|(url, _)| url)
    }

    /// Never send account headers to the audio host. Some direct URLs are
    /// bound to the requesting client, so keep that user agent for every seek.
    pub fn stream_with_agent(&self, id: &str) -> Result<(String, &'static str)> {
        self.stream_as(id, AudioFormat::Automatic)
    }

    pub fn stream_as(&self, id: &str, wanted: AudioFormat) -> Result<(String, &'static str)> {
        self.resolve_stream(id, wanted, |_, _| {})
    }

    /// Report a bounded classification for each anonymous player request.
    /// Never emit remote response text, user identifiers or media URLs.
    pub fn probe_stream(&self, id: &str, mut report: impl FnMut(&str)) -> Result<()> {
        if self.session.is_some() {
            return Err(Error::Unauthorized);
        }
        self.resolve_stream(id, AudioFormat::Automatic, |profile, result| {
            report(&format!("{profile:?} {result}"))
        })
        .map(|_| ())
    }

    fn resolve_stream(
        &self,
        id: &str,
        wanted: AudioFormat,
        mut report: impl FnMut(Profile, &str),
    ) -> Result<(String, &'static str)> {
        if id.is_empty() {
            return Err(Error::Unavailable);
        }
        let profiles = if self.session.is_some() {
            [Profile::Music, Profile::VisionOs, Profile::Ios]
        } else {
            [Profile::VisionOs, Profile::Ios, Profile::Music]
        };
        let mut failure = Error::Unavailable;
        for profile in profiles {
            let mut body = json!({"videoId": id});
            if matches!(profile, Profile::Music) {
                body["playbackContext"] =
                    json!({"contentPlaybackContext":{"html5Preference":"HTML5_PREF_WANTS"}});
            }
            let response = match self.post("player", profile, body) {
                Ok(value) => value,
                Err(Error::Cancelled) => return Err(Error::Cancelled),
                Err(Error::Unauthorized) => return Err(Error::Unauthorized),
                Err(Error::Network) => return Err(Error::Network),
                Err(_) => {
                    report(profile, "player request unsuccessful");
                    continue;
                }
            };
            let Some(url) = best_audio(&response, id, wanted) else {
                report(
                    profile,
                    match response["playabilityStatus"]["status"].as_str() {
                        Some("OK") if response["streamingData"]["adaptiveFormats"].is_array() => {
                            "no supported direct audio URL"
                        }
                        Some("OK") => "no adaptive formats",
                        Some("LOGIN_REQUIRED") => "sign-in required",
                        Some("UNPLAYABLE") => "track unavailable",
                        _ => "player declined the request",
                    },
                );
                continue;
            };
            match self.probe_byte(url, profile, &mut report) {
                Ok(resolved) => return Ok((resolved, profile.user_agent())),
                Err(Error::Cancelled) => return Err(Error::Cancelled),
                Err(err) => failure = err,
            }
        }
        Err(failure)
    }

    // Keep redirects disabled on the account client. The media CDN may
    // redirect to a regional host, so validate each hop before requesting it.
    fn probe_byte(
        &self,
        url: &str,
        profile: Profile,
        report: &mut impl FnMut(Profile, &str),
    ) -> Result<String> {
        let mut url = Url::parse(url).map_err(|_| Error::Unavailable)?;
        for _ in 0..5 {
            self.active()?;
            if !media_url(&url) {
                return Err(Error::Unavailable);
            }
            let mut response = self
                .client()?
                .get(url.clone())
                .header(USER_AGENT, profile.user_agent())
                .header(ORIGIN, MUSIC_ORIGIN)
                .header(ACCEPT_ENCODING, "identity")
                .header(RANGE, "bytes=0-0")
                .timeout(Duration::from_secs(6))
                .send()
                .map_err(|_| Error::Network)?;
            self.active()?;
            if response.status().is_redirection() {
                let location = response
                    .headers()
                    .get(LOCATION)
                    .and_then(|h| h.to_str().ok())
                    .ok_or(Error::Unavailable)?;
                url = url.join(location).map_err(|_| Error::Unavailable)?;
                continue;
            }
            if response.status() != reqwest::StatusCode::PARTIAL_CONTENT
                || !response
                    .headers()
                    .get(CONTENT_RANGE)
                    .and_then(|h| h.to_str().ok())
                    .is_some_and(|value| value.starts_with("bytes 0-0/"))
            {
                report(
                    profile,
                    &format!("range probe returned HTTP {}", response.status().as_u16()),
                );
                return Err(Error::Unavailable);
            }
            response.read_exact(&mut [0]).map_err(|_| Error::Network)?;
            report(profile, "received one audio byte");
            return Ok(url.to_string());
        }
        Err(Error::Unavailable)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn audio_must_match_track_and_trusted_media_host() {
        let player = json!({
            "playabilityStatus":{"status":"OK"}, "videoDetails":{"videoId":"one"},
            "streamingData":{"adaptiveFormats":[
                {"mimeType":"audio/mp4; codecs=\"mp4a.40.2\"","bitrate":700,"url":"https://example.invalid/file"},
                {"mimeType":"audio/webm; codecs=\"opus\"","bitrate":300,"url":"https://r.googlevideo.com/opus"},
                {"mimeType":"audio/mp4; codecs=\"mp4a.40.2\"","bitrate":200,"url":"https://r.googlevideo.com/aac"},
                {"mimeType":"audio/mp4; codecs=\"mp4a.40.2\"","bitrate":500,"signatureCipher":"opaque"}
            ]}
        });
        assert_eq!(
            best_audio(&player, "one", AudioFormat::Aac),
            Some("https://r.googlevideo.com/aac")
        );
        assert_eq!(best_audio(&player, "other", AudioFormat::Automatic), None);
        assert_eq!(
            best_audio(&player, "one", AudioFormat::Saver),
            Some("https://r.googlevideo.com/aac")
        );
        assert_eq!(
            best_audio(&player, "one", AudioFormat::Highest),
            Some("https://r.googlevideo.com/opus")
        );
        assert_eq!(
            best_audio(&player, "one", AudioFormat::Opus),
            Some("https://r.googlevideo.com/opus")
        );
    }
}
