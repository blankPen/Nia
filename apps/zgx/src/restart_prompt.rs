//! Asking before Nia restarts its engine while chats are still working.
//!
//! Restarting Nia (Reload Nia, Restart to update, or restarting a stale
//! engine from the sidebar chip) stops the engine service and starts it
//! again — for an app update, the engine in the new bundle. A running turn
//! or bot worker would be interrupted, so the app asks first: "N chats are
//! still working. Restarting Nia stops its engine, which interrupts them;
//! they stay in their chats and can be continued afterwards." Only "Restart
//! Now" goes on; Cancel (or a platform without the alert) leaves everything
//! running.
//!
//! The question's words are the scripts' (`ui.t`, in the language the app
//! shows), handed over as they change (`app.restart_words`).

use std::cell::RefCell;

use crate::quit_prompt::COUNT_MARK;

/// The question, in the app's language: the message for one chat and for
/// many (its count written as [`COUNT_MARK`]), the detail, and the buttons.
#[derive(Debug, Clone, PartialEq)]
pub struct Words {
    pub one: String,
    pub other: String,
    pub detail: String,
    pub now: String,
    pub cancel: String,
}

impl Default for Words {
    fn default() -> Self {
        Self {
            one: "1 chat is still working.".into(),
            other: format!("{COUNT_MARK} chats are still working."),
            detail: "Restarting Nia stops and starts its engine service. Work still running is interrupted; the chats stay and can be continued afterwards. Restart now?".into(),
            now: "Restart Now".into(),
            cancel: "Cancel".into(),
        }
    }
}

impl Words {
    pub fn message(&self, working: usize) -> String {
        if working == 1 {
            self.one.clone()
        } else {
            ["999,999", "999\u{a0}999", "999\u{202f}999", "999 999", "999.999", COUNT_MARK]
                .iter()
                .fold(self.other.clone(), |text, mark| text.replace(mark, &working.to_string()))
        }
    }
}

thread_local! {
    static WORDS: RefCell<Words> = RefCell::new(Words::default());
}

/// `app.restart_words`: the scripts' words for the question.
pub fn install(host: &zgx_script::ScriptHost) {
    crate::plugins::app_action(&host, "app.restart_words", |args| {
        let field = |key: &str| {
            args.field(key)
                .map(crate::auth::text)
                .filter(|text| !text.is_empty())
        };
        WORDS.with(|words| {
            let mut words = words.borrow_mut();
            let defaults = Words::default();
            *words = Words {
                one: field("one").unwrap_or(defaults.one),
                other: field("other").unwrap_or(defaults.other),
                detail: field("detail").unwrap_or(defaults.detail),
                now: field("now").unwrap_or(defaults.now),
                cancel: field("cancel").unwrap_or(defaults.cancel),
            };
        });
    });
}

/// Whether to go on with a restart that would interrupt `working` chats, as
/// the person answered the native alert. Nothing running: no question.
pub fn confirm(working: usize) -> bool {
    if working == 0 {
        return true;
    }
    let words = WORDS.with(|words| words.borrow().clone());
    ask(&words, working)
}

#[cfg(target_os = "macos")]
fn ask(words: &Words, working: usize) -> bool {
    use objc::runtime::Object;
    use objc::{class, msg_send, sel, sel_impl};
    let string = |text: &str| -> *mut Object {
        let text = std::ffi::CString::new(text.replace('\0', "")).unwrap_or_default();
        // SAFETY: a NUL-terminated UTF-8 string; NSString copies it.
        unsafe { msg_send![class!(NSString), stringWithUTF8String: text.as_ptr()] }
    };
    // SAFETY: AppKit's NSAlert is modal and returns the button pressed (1000
    // for the first). The app's UI actions run on the main thread.
    unsafe {
        let alert: *mut Object = msg_send![class!(NSAlert), new];
        let _: () = msg_send![alert, setMessageText: string(&words.message(working))];
        let _: () = msg_send![alert, setInformativeText: string(&words.detail)];
        let _: *mut Object = msg_send![alert, addButtonWithTitle: string(&words.now)];
        let _: *mut Object = msg_send![alert, addButtonWithTitle: string(&words.cancel)];
        let app: *mut Object = msg_send![class!(NSApplication), sharedApplication];
        let _: () = msg_send![app, activateIgnoringOtherApps: true];
        let pressed: isize = msg_send![alert, runModal];
        let _: () = msg_send![alert, release];
        pressed == 1000
    }
}

/// No alert here: work still running is not interrupted without asking.
#[cfg(not(target_os = "macos"))]
fn ask(_words: &Words, _working: usize) -> bool {
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nothing_running_asks_nothing() {
        assert!(confirm(0));
    }

    #[test]
    fn the_count_is_written_into_the_message() {
        let words = Words::default();
        assert_eq!(words.message(1), "1 chat is still working.");
        assert_eq!(words.message(4), "4 chats are still working.");
        let grouped = Words {
            other: "999,999 chats are still working.".into(),
            ..Words::default()
        };
        assert_eq!(grouped.message(12), "12 chats are still working.");
    }
}
