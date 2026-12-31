//! Importing cookies from the browsers on this Mac into the in-app browser
//! (Settings → Browsing, ui/screens/settings/browser.luau):
//!
//!   browser.cookies.scan                       which browsers are here, and how many cookies
//!                                              { supported, browsers: [{ id, name, status, profiles, cookies }] }
//!   browser.cookies.import { browser, profile } → { imported, profiles, expired, failed }
//!                                              or an error word: unsupported / not_found /
//!                                              permission / keychain / failed
//!
//! Reading the browsers' stores is nia-browser-cookies' job, on a thread of
//! its own (SQLite copies, the Keychain). Writing into the in-app browser's
//! storage happens here, on the main thread: zgx opens each browser profile
//! as a WKWebsiteDataStore named after the profile (zgx-desktop webkit.rs
//! `data_store`), so the same profile name the panel's browser tab opens is
//! the store these cookies are set on.

use zgx_script::{ScriptHost, Value};

pub fn install(host: &ScriptHost) {
    crate::plugins::app_async_action(host, "browser.cookies.scan", |_| async move {
        let scan = crate::favicons::off_thread(nia_browser_cookies::scan)
            .await
            .ok_or_else(|| "failed".to_string())?;
        Ok(scan_value(&scan))
    });
    crate::plugins::app_async_action(host, "browser.cookies.import", |arg| {
        let browser = arg.field("browser").map(crate::auth::text).unwrap_or_default();
        let profile = arg.field("profile").map(crate::auth::text).unwrap_or_default();
        async move {
            // Only the profile names the browser tabs use (`nia-<user>` /
            // `nia-local`), never an arbitrary data store.
            if !valid_profile(&profile) {
                return Err("failed".to_string());
            }
            let report = crate::favicons::off_thread(move || nia_browser_cookies::import(&browser))
                .await
                .ok_or_else(|| "failed".to_string())?
                .map_err(|err| err.code().to_string())?;
            if !report.cookies.is_empty() {
                write(&profile, &report.cookies).await?;
            }
            Ok(Value::record([
                ("imported", Value::from(report.cookies.len() as f64)),
                ("profiles", Value::from(report.profiles as f64)),
                ("expired", Value::from(report.expired as f64)),
                ("failed", Value::from(report.failed as f64)),
            ]))
        }
    });
}

fn valid_profile(profile: &str) -> bool {
    profile.starts_with("nia-")
        && profile.len() > 4
        && profile.len() <= 256
        && !profile.chars().any(char::is_control)
}

fn scan_value(scan: &nia_browser_cookies::Scan) -> Value {
    let browsers: Vec<Value> = scan
        .browsers
        .iter()
        .map(|b| {
            Value::record([
                ("id", Value::from(b.id)),
                ("name", Value::from(b.name)),
                ("status", Value::from(b.status.code())),
                ("profiles", Value::from(b.profiles as f64)),
                ("cookies", Value::from(b.cookies as f64)),
            ])
        })
        .collect();
    Value::record([
        ("supported", Value::Bool(scan.supported)),
        ("browsers", Value::List(browsers.into())),
    ])
}

#[cfg(target_os = "macos")]
async fn write(profile: &str, cookies: &[nia_browser_cookies::Cookie]) -> Result<(), String> {
    mac::set_cookies(profile, cookies).await
}

#[cfg(not(target_os = "macos"))]
async fn write(_profile: &str, _cookies: &[nia_browser_cookies::Cookie]) -> Result<(), String> {
    Err("unsupported".to_string())
}

#[cfg(target_os = "macos")]
mod mac {
    use std::ffi::CString;

    use nia_browser_cookies::Cookie;
    use objc::rc::autoreleasepool;
    use objc::runtime::Object;
    use objc::{class, msg_send, sel, sel_impl};
    use objc2::MainThreadMarker;
    use objc2::rc::Retained;
    use objc2_foundation::{NSArray, NSHTTPCookie, NSString, NSUUID};
    use objc2_web_kit::WKWebsiteDataStore;

    // NSHTTPCookie 的属性键（这些字符串就是 WebKit 认的键）。
    const P_NAME: &str = "Name";
    const P_VALUE: &str = "Value";
    const P_DOMAIN: &str = "Domain";
    const P_PATH: &str = "Path";
    const P_SECURE: &str = "Secure";
    // NSHTTPCookie 没有公开的 HttpOnly 常量，但 WebKit 认这个键。
    const P_HTTP_ONLY: &str = "HttpOnly";
    const P_EXPIRES: &str = "Expires";
    const P_SAME_SITE: &str = "SameSite";

    pub(super) async fn set_cookies(profile: &str, cookies: &[Cookie]) -> Result<(), String> {
        let mtm = MainThreadMarker::new().ok_or_else(|| "failed".to_string())?;
        // Named data stores need macOS 14; before that zgx's named profile is
        // an ephemeral store with no identifier to write to.
        let named: bool = unsafe {
            msg_send![
                class!(WKWebsiteDataStore),
                respondsToSelector: sel!(dataStoreForIdentifier:)
            ]
        };
        if !named {
            return Err("unsupported".to_string());
        }
        let bytes = identifier(profile);
        let text: String = bytes
            .iter()
            .enumerate()
            .map(|(i, b)| {
                let dash = if matches!(i, 4 | 6 | 8 | 10) { "-" } else { "" };
                format!("{dash}{b:02X}")
            })
            .collect();
        let uuid = NSUUID::from_string(&NSString::from_str(&text))
            .unwrap_or_else(|| NSUUID::from_bytes(bytes));
        let store: Retained<WKWebsiteDataStore> =
            unsafe { WKWebsiteDataStore::dataStoreForIdentifier(&uuid, mtm) };
        let http_store = unsafe { store.httpCookieStore() };
        let array = build_array(cookies);
        if array.is_null() {
            return Ok(());
        }
        let ns_cookies: &NSArray<NSHTTPCookie> = unsafe { &*(array as *const NSArray<NSHTTPCookie>) };
        let (tx, mut rx) = zgx::task::latest::<()>();
        let done = block2::RcBlock::new(move || {
            let _ = tx.send(());
        });
        unsafe { http_store.setCookies_completionHandler(ns_cookies, Some(&done)) };
        let _ = rx.recv().await;
        unsafe {
            let _: () = msg_send![array, release];
        }
        Ok(())
    }

    /// The UUID zgx's `identifier` gives a profile name (FNV-1a, two lanes,
    /// version 5 shape): the same name lands on the same WKWebsiteDataStore.
    fn identifier(name: &str) -> [u8; 16] {
        let lane = |seed: u64| {
            name.bytes().fold(seed, |hash, byte| {
                (hash ^ u64::from(byte)).wrapping_mul(0x0000_0100_0000_01b3)
            })
        };
        let mut bytes = [0u8; 16];
        bytes[..8].copy_from_slice(&lane(0xcbf2_9ce4_8422_2325).to_be_bytes());
        bytes[8..].copy_from_slice(&lane(0x6c62_272e_07bb_0142).to_be_bytes());
        bytes[6] = (bytes[6] & 0x0f) | 0x50;
        bytes[8] = (bytes[8] & 0x3f) | 0x80;
        bytes
    }

    /// Builds the NSHTTPCookies in an autorelease pool and returns a
    /// retained NSArray of them (the caller releases it), or null when none
    /// could be made.
    fn build_array(cookies: &[Cookie]) -> *mut Object {
        autoreleasepool(|| unsafe {
            let array: *mut Object = msg_send![class!(NSMutableArray), array];
            if array.is_null() {
                return std::ptr::null_mut();
            }
            let mut count = 0usize;
            for cookie in cookies {
                let Some(object) = cookie_object(cookie) else {
                    continue;
                };
                let _: () = msg_send![array, addObject: object];
                count += 1;
            }
            if count == 0 {
                return std::ptr::null_mut();
            }
            let _: *mut Object = msg_send![array, retain];
            array
        })
    }

    unsafe fn ns_string(text: &str) -> *mut Object {
        // A NUL would cut the string short; cookie fields never hold one.
        let clean: String = text.chars().filter(|c| *c != '\0').collect();
        let c = CString::new(clean).unwrap_or_default();
        unsafe { msg_send![class!(NSString), stringWithUTF8String: c.as_ptr()] }
    }

    unsafe fn put(dict: *mut Object, key: &str, value: *mut Object) {
        if value.is_null() {
            return;
        }
        let key = unsafe { ns_string(key) };
        unsafe {
            let _: () = msg_send![dict, setObject: value forKey: key];
        }
    }

    unsafe fn cookie_object(cookie: &Cookie) -> Option<*mut Object> {
        if cookie.name.is_empty() || cookie.domain.is_empty() {
            return None;
        }
        let dict: *mut Object = unsafe { msg_send![class!(NSMutableDictionary), dictionary] };
        if dict.is_null() {
            return None;
        }
        unsafe {
            put(dict, P_NAME, ns_string(&cookie.name));
            put(dict, P_VALUE, ns_string(&cookie.value));
            put(dict, P_DOMAIN, ns_string(&cookie.domain));
            put(
                dict,
                P_PATH,
                ns_string(if cookie.path.is_empty() { "/" } else { &cookie.path }),
            );
            if cookie.secure {
                let yes: *mut Object = msg_send![class!(NSNumber), numberWithBool: true];
                put(dict, P_SECURE, yes);
            }
            if cookie.http_only {
                let yes: *mut Object = msg_send![class!(NSNumber), numberWithBool: true];
                put(dict, P_HTTP_ONLY, yes);
            }
            // No Expires: a session cookie (kept until the app quits).
            if let Some(secs) = cookie.expires {
                let date: *mut Object =
                    msg_send![class!(NSDate), dateWithTimeIntervalSince1970: secs as f64];
                put(dict, P_EXPIRES, date);
            }
            if let Some(policy) = cookie.same_site.as_str() {
                put(dict, P_SAME_SITE, ns_string(policy));
            }
            let object: *mut Object =
                msg_send![class!(NSHTTPCookie), cookieWithProperties: dict];
            if object.is_null() { None } else { Some(object) }
        }
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        #[test]
        fn identifier_is_a_stable_v5_shaped_uuid() {
            let a = identifier("nia-local");
            assert_eq!(a, identifier("nia-local"));
            assert_ne!(a, identifier("nia-user_ada"));
            assert_eq!(a[6] & 0xf0, 0x50);
            assert_eq!(a[8] & 0xc0, 0x80);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn profile_names_are_limited_to_browser_profiles() {
        assert!(valid_profile("nia-local"));
        assert!(valid_profile("nia-user_ada"));
        assert!(!valid_profile(""));
        assert!(!valid_profile("nia-"));
        assert!(!valid_profile("Default"));
        assert!(!valid_profile("nia-x\ny"));
    }
}
