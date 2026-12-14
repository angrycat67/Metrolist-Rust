use anyhow::{Context, Result};
use serde_json::{Value, json};
use std::{
    collections::BTreeMap,
    path::Path,
    ptr,
    time::{Duration, Instant},
};
use tao::{
    event::{Event, WindowEvent},
    event_loop::{ControlFlow, EventLoopBuilder},
    platform::{
        run_return::EventLoopExtRunReturn,
        windows::{EventLoopBuilderExtWindows, WindowBuilderExtWindows},
    },
    window::WindowBuilder,
};
use windows_sys::Win32::{
    Foundation::LocalFree,
    Security::Cryptography::{
        CRYPT_INTEGER_BLOB, CRYPTPROTECT_UI_FORBIDDEN, CryptProtectData, CryptUnprotectData,
    },
};
use wry::{NewWindowResponse, WebContext, WebViewBuilder};

/// Keep taskbar grouping separate from the original desktop client.
pub fn identify_app() {
    // The constant is NUL-terminated UTF-16 and lives for the whole process.
    unsafe {
        windows_sys::Win32::UI::Shell::SetCurrentProcessExplicitAppUserModelID(
            windows_sys::core::w!("Metrolist.Rust.Desktop"),
        );
    }
}

pub(super) fn protect(mut input: Vec<u8>, seal: bool) -> Result<Vec<u8>> {
    let data = CRYPT_INTEGER_BLOB {
        cbData: input.len().try_into()?,
        pbData: input.as_mut_ptr(),
    };
    let mut out = CRYPT_INTEGER_BLOB::default();
    // DPAPI binds the ciphertext to the current Windows user. No machine-wide flag.
    unsafe {
        let ok = if seal {
            CryptProtectData(
                &data,
                ptr::null(),
                ptr::null(),
                ptr::null(),
                ptr::null(),
                CRYPTPROTECT_UI_FORBIDDEN,
                &mut out,
            )
        } else {
            CryptUnprotectData(
                &data,
                ptr::null_mut(),
                ptr::null(),
                ptr::null(),
                ptr::null(),
                CRYPTPROTECT_UI_FORBIDDEN,
                &mut out,
            )
        };
        if ok == 0 {
            return Err(std::io::Error::last_os_error().into());
        }
        let result = std::slice::from_raw_parts(out.pbData, out.cbData as usize).to_vec();
        LocalFree(out.pbData.cast());
        Ok(result)
    }
}

const MUSIC: &str = "https://music.youtube.com/";
const YOUTUBE: &str = "https://www.youtube.com/";
const AUTH_COOKIES: [&str; 3] = ["SAPISID", "__Secure-3PAPISID", "__Secure-1PAPISID"];

fn login_url(url: &str) -> bool {
    [
        "https://accounts.google.com/",
        "https://accounts.youtube.com/",
        MUSIC,
        YOUTUBE,
        "https://consent.youtube.com/",
        "https://consent.google.com/",
    ]
    .iter()
    .any(|origin| url.starts_with(origin))
}

const SNAPSHOT: &str = r#"(() => {
    if (location.origin !== 'https://music.youtube.com') return null;
    const cfg = key => window.ytcfg?.get?.(key) ?? window.ytcfg?.data_?.[key] ?? window.yt?.config_?.[key];
    const signedIn = cfg('LOGGED_IN') ?? cfg('IS_SIGNED_IN');
    const index = cfg('SESSION_INDEX') ?? new URL(location.href).searchParams.get('authuser');
    return {
        signedIn,
        visitorData: cfg('VISITOR_DATA') || cfg('INNERTUBE_CONTEXT')?.client?.visitorData,
        authUser: index == null ? null : String(index),
        dataSyncId: cfg('DATASYNC_ID'),
        delegatedSessionId: cfg('DELEGATED_SESSION_ID')
    };
})()"#;

fn login_snapshot(snapshot: &str) -> Option<Value> {
    let mut data: Value = serde_json::from_str(snapshot).ok()?;
    let signed_in = data["signedIn"].as_bool();
    if signed_in == Some(false) || !data.is_object() {
        return None;
    }
    match data["authUser"].as_str() {
        Some(index) => {
            index.parse::<u32>().ok()?;
        }
        // An explicitly signed-in page can omit the default account index.
        None if data["authUser"].is_null() && signed_in == Some(true) => {
            data["authUser"] = json!(0);
        }
        None => return None,
    }
    Some(data)
}

enum LoginEvent {
    Snapshot(String),
    Navigate(String),
}

/// Runs on a dedicated thread. Only this temporary window uses WebView2.
pub fn sign_in(folder: &Path) -> Result<Option<String>> {
    let mut events = EventLoopBuilder::<LoginEvent>::with_user_event()
        .with_any_thread(true)
        .build();
    let proxy = events.create_proxy();
    let window = WindowBuilder::new()
        // Tao and Slint's winit backend both register "Window Class" by default.
        // Reusing it sends Tao's window messages to winit's window procedure.
        .with_window_classname("MetrolistRustSignInWindow")
        .with_title("Metrolist · YouTube Music")
        .with_inner_size(tao::dpi::LogicalSize::new(540., 740.))
        .build(&events)?;
    let mut context = WebContext::new(Some(folder.join("Login")));
    let popup = proxy.clone();
    let web = WebViewBuilder::new_with_web_context(&mut context)
        .with_incognito(true)
        .with_devtools(false)
        .with_navigation_handler(|url| login_url(&url))
        .with_new_window_req_handler(move |url, _| {
            if login_url(&url) {
                let _ = popup.send_event(LoginEvent::Navigate(url));
            }
            NewWindowResponse::Deny
        })
        .with_download_started_handler(|_, _| false)
        .with_url(
            "https://accounts.google.com/ServiceLogin?continue=https%3A%2F%2Fmusic.youtube.com%2F",
        )
        .build(&window)
        .context("Sign-in requires the Microsoft Edge WebView2 Runtime")?;
    let mut result = Ok(None);
    let mut next = Instant::now();
    let mut returned_at = None;
    let on_music = || web.url().is_ok_and(|s| s.starts_with(MUSIC));
    events.run_return(|event, _, flow| {
        *flow = ControlFlow::WaitUntil(next);
        match event {
            Event::WindowEvent {
                event: WindowEvent::CloseRequested,
                ..
            } => {
                if returned_at.is_some() {
                    result = Err(anyhow::anyhow!(
                        "Google sign-in closed before YouTube Music returned a session. Try an existing token."
                    ));
                }
                *flow = ControlFlow::Exit;
            }
            Event::MainEventsCleared if Instant::now() >= next => {
                next = Instant::now() + Duration::from_millis(850);
                *flow = ControlFlow::WaitUntil(next);
                if on_music() {
                    let start = returned_at.get_or_insert_with(Instant::now);
                    if start.elapsed() >= Duration::from_secs(60) {
                        result = Err(anyhow::anyhow!(
                            "YouTube Music did not return a session after sign-in. You can retry or use a token."
                        ));
                        *flow = ControlFlow::Exit;
                        return;
                    }
                    let proxy = proxy.clone();
                    let _ = web.evaluate_script_with_callback(SNAPSHOT, move |snapshot| {
                        let _ = proxy.send_event(LoginEvent::Snapshot(snapshot));
                    });
                } else {
                    returned_at = None;
                }
            }
            Event::UserEvent(LoginEvent::Navigate(url)) => {
                let _ = web.load_url(&url);
            }
            Event::UserEvent(LoginEvent::Snapshot(snapshot)) if on_music() => {
                let Some(mut data) = login_snapshot(&snapshot) else {
                    return;
                };
                // Music-host cookies take precedence over cookies scoped to YouTube.
                let mut cookies = BTreeMap::new();
                for host in [YOUTUBE, MUSIC] {
                    let Ok(scoped) = web.cookies_for_url(host) else {
                        return;
                    };
                    for cookie in scoped {
                        if !cookie.value().is_empty() {
                            cookies.insert(cookie.name().to_owned(), cookie.value().to_owned());
                        }
                    }
                }
                if !on_music() || !AUTH_COOKIES.iter().any(|name| cookies.contains_key(*name)) {
                    return;
                }
                data["cookie"] = json!(
                    cookies
                        .into_iter()
                        .map(|(name, value)| format!("{name}={value}"))
                        .collect::<Vec<_>>()
                        .join("; ")
                );
                result = Ok(Some(data.to_string()));
                *flow = ControlFlow::Exit;
            }
            _ => (),
        }
    });
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn snapshot_waits_for_login_and_accepts_a_missing_visitor() {
        assert!(login_snapshot("null").is_none());
        assert!(login_snapshot(r#"{"signedIn":false,"authUser":"0"}"#).is_none());
        assert!(login_snapshot(r#"{"visitorData":"waiting"}"#).is_none());
        assert_eq!(
            login_snapshot(r#"{"authUser":"2"}"#).unwrap()["authUser"],
            "2"
        );
        assert_eq!(
            login_snapshot(r#"{"signedIn":true}"#).unwrap()["authUser"],
            0
        );
        assert!(login_snapshot(r#"{"signedIn":true,"authUser":"bad"}"#).is_none());
    }
}
