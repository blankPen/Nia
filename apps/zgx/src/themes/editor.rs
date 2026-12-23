//! One non-modal colour editor per owner. Its own script host has no
//! template, engine or library watcher. Only the owner wears the draft.
use std::cell::{Cell, RefCell};
use std::rc::Rc;

use zgx_desktop::{Tabbing, WindowContext, WindowHandle, WindowOptions};
use zgx_script::{ScriptHost, Shared, Value};

use crate::plugins::{app_action, app_async_action, value_json};

const ENTRY: &str = "theme_editor.luau";

#[derive(Clone)]
struct Owner {
    window: WindowHandle,
    preview: Shared,
    editor: Rc<RefCell<Option<WindowHandle>>>,
}

impl Owner {
    fn show(&self, draft: Value) {
        if !self.window.is_closed() && self.preview.set(draft) {
            // The active window is the editor. Wake its owner's frame loop too.
            self.window.request_redraw();
        }
    }
}

pub(super) fn install(cx: &mut WindowContext, host: &ScriptHost) {
    let editor = Rc::new(RefCell::new(None::<WindowHandle>));
    let owner = Owner {
        window: cx.window.clone(),
        preview: host.shared("themes.preview", Value::Nil),
        editor: editor.clone(),
    };
    cx.on_closed(move || {
        if let Some(child) = editor.borrow_mut().take() {
            child.close();
        }
    });
    let windows = cx.windows.clone();
    app_action(host, "themes.edit", move |seed| {
        if let Some(child) = owner.editor.borrow().as_ref() {
            child.set_minimized(false);
            child.request_focus();
            return;
        }
        let options = WindowOptions {
            title: seed.field("title").map(crate::auth::text).unwrap_or_default(),
            width: 532.,
            height: 458.,
            min_size: Some((490., 372.)),
            tabbing: Tabbing::Disallowed,
            frame_autosave: Some("nia-zgx-theme-editor".into()),
            ..Default::default()
        };
        let parent = owner.clone();
        let child = windows.open(options, move |cx| open(cx, parent, seed));
        *owner.editor.borrow_mut() = Some(child);
    });
}

fn open(cx: &mut WindowContext, owner: Owner, seed: Value) {
    if owner.window.is_closed() {
        cx.window.close();
        return;
    }
    let host = ScriptHost::new(&cx.ui.runtime, crate::ui_dir().join(ENTRY)).limits(crate::script_limits());
    crate::errors::attach_host(&host, ENTRY);
    host.window_zoom(&cx.ui);
    host.shared("themes.editor", seed);
    host.shared("platform", std::env::consts::OS);
    crate::haptics::install(&host);

    let preview = owner.clone();
    app_action(&host, "themes.preview", move |draft| preview.show(draft));
    let window = cx.window.clone();
    app_action(&host, "close", move |_| window.request_close());

    // Don't let a title bar close dispose of an in-flight save. A failed
    // save leaves the draft editable and the original choice intact.
    let saving = Rc::new(Cell::new(false));
    let busy = saving.clone();
    cx.on_close_requested(move || !busy.get());
    let target = owner.clone();
    let applied = Rc::new(Cell::new(false));
    let committed = applied.clone();
    let child = cx.window.clone();
    app_async_action(&host, "themes.apply", move |arg| {
        let (saving, target, committed, child) = (saving.clone(), target.clone(), committed.clone(), child.clone());
        async move {
            let dir = super::data_dir().ok_or("Themes aren't available right now")?;
            if saving.replace(true) {
                return Err("Already saving".into());
            }
            let draft = value_json(&arg);
            let result = super::off_thread(move || super::save_and_apply(&dir, &draft)).await;
            saving.set(false);
            result.ok_or("Saving the theme stopped")??;
            super::publish();
            committed.set(true);
            target.show(Value::record([
                ("saved", Value::Bool(true)),
                ("scheme", arg.field("scheme").cloned().unwrap_or(Value::Nil)),
                ("useAccent", arg.field("useAccent").cloned().unwrap_or(Value::Bool(false))),
            ]));
            child.close();
            Ok(Value::Nil)
        }
    });

    crate::serve_sheet(cx, host, ENTRY, false);
    cx.on_closed(move || {
        owner.editor.borrow_mut().take();
        if !applied.get() {
            owner.show(Value::Nil);
        }
    });
}
