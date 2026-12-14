use anyhow::{Context, Result};
use serde_json::{Value, json};
use std::{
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
const SNAPSHOT: &str = r#"(() => {
    if (location.origin !== 'https://music.youtube.com') return null;
    const cfg = window.ytcfg?.data_ || {};
    const yt = window.yt?.config_ || {};
    const index = yt.SESSION_INDEX ?? cfg.SESSION_INDEX;
    return {
        visitorData: yt.VISITOR_DATA || cfg.VISITOR_DATA,
        authUser: index == null ? null : String(index),
        dataSyncId: yt.DATASYNC_ID || cfg.DATASYNC_ID,
        delegatedSessionId: yt.DELEGATED_SESSION_ID || cfg.DELEGATED_SESSION_ID
    };
})()"#;

/// Runs on a dedicated thread. Only this temporary window uses WebView2.
pub fn sign_in(folder: &Path) -> Result<Option<String>> {
    let mut events = EventLoopBuilder::<String>::with_user_event()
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
    let web = WebViewBuilder::new_with_web_context(&mut context)
        .with_incognito(true)
        .with_devtools(false)
        .with_navigation_handler(|url| {
            [
                "https://accounts.google.com/",
                MUSIC,
                "https://www.youtube.com/",
                "https://consent.youtube.com/",
                "https://consent.google.com/",
            ]
            .iter()
            .any(|origin| url.starts_with(origin))
        })
        .with_new_window_req_handler(|_, _| NewWindowResponse::Deny)
        .with_download_started_handler(|_, _| false)
        .with_url(
            "https://accounts.google.com/ServiceLogin?continue=https%3A%2F%2Fmusic.youtube.com%2F",
        )
        .build(&window)
        .context("Sign-in requires the Microsoft Edge WebView2 Runtime")?;
    let mut result = None;
    let mut next = Instant::now();
    let on_music = || web.url().is_ok_and(|s| s.starts_with(MUSIC));
    events.run_return(|event, _, flow| {
        *flow = ControlFlow::WaitUntil(next);
        match event {
            Event::WindowEvent {
                event: WindowEvent::CloseRequested,
                ..
            } => *flow = ControlFlow::Exit,
            Event::MainEventsCleared if Instant::now() >= next => {
                next = Instant::now() + Duration::from_millis(850);
                *flow = ControlFlow::WaitUntil(next);
                if on_music() {
                    let proxy = proxy.clone();
                    let _ = web.evaluate_script_with_callback(SNAPSHOT, move |snapshot| {
                        let _ = proxy.send_event(snapshot);
                    });
                }
            }
            Event::UserEvent(snapshot) if on_music() => {
                let Ok(mut data) = serde_json::from_str::<Value>(&snapshot) else {
                    return;
                };
                if data["visitorData"].as_str().is_none_or(str::is_empty)
                    || data["authUser"]
                        .as_str()
                        .and_then(|s| s.parse::<u32>().ok())
                        .is_none()
                {
                    return;
                }
                let Ok(cookies) = web.cookies_for_url(MUSIC) else {
                    return;
                };
                if !cookies.iter().any(|c| {
                    matches!(
                        c.name(),
                        "SAPISID" | "__Secure-3PAPISID" | "__Secure-1PAPISID"
                    ) && !c.value().is_empty()
                }) {
                    return;
                }
                data["cookie"] = json!(
                    cookies
                        .iter()
                        .map(|c| format!("{}={}", c.name(), c.value()))
                        .collect::<Vec<_>>()
                        .join("; ")
                );
                result = Some(data.to_string());
                *flow = ControlFlow::Exit;
            }
            _ => (),
        }
    });
    Ok(result)
}
