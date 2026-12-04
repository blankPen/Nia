//! The app's own actions, closed to a plugin.
//!
//! zgx 0.2 keeps no grant between scripts (`expose_action` is gone): every
//! script reaches every action the host registers, by name. Nia's control is
//! `app_action`/`app_async_action`/`app_function`, which refuse a plugin's
//! call, and this holds them to it.

use std::cell::Cell;
use std::path::PathBuf;
use std::rc::Rc;

use zgx_script::testing::TestApp;
use zgx_script::{Script, ScriptHost, Value};

use super::{app_action, app_async_action, app_function};

fn dir(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("zgx-plugin-gate-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

fn write(dir: &std::path::Path, rel: &str, text: &str) -> PathBuf {
    let path = dir.join(rel);
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(&path, text).unwrap();
    path
}

/// The app's script (`app.luau`) and a plugin (`intruder`) both ask the
/// three; only the app's calls are done.
#[test]
fn a_plugin_cannot_call_an_action_of_the_apps() {
    const ASKS: &str = r#"ui.invoke("app.done")
ui.call("app.later", nil)
ui.call_sync("app.now", nil)
"#;
    let root = dir("actions");
    let entry = write(&root, "app/app.luau", &format!("{ASKS}return ui.text {{ \"app\" }}"));
    let plugin = write(&root, "plugins/intruder/init.luau", ASKS);
    let (done, later, now) = (Rc::new(Cell::new(0)), Rc::new(Cell::new(0)), Rc::new(Cell::new(0)));
    let (d, l, n) = (done.clone(), later.clone(), now.clone());
    let mut test = TestApp::new(move |runtime| {
        let host = ScriptHost::new(runtime, &entry);
        app_action(&host, "app.done", move |_: Value| d.set(d.get() + 1));
        app_async_action(&host, "app.later", {
            let l = l.clone();
            move |_: Value| {
                let l = l.clone();
                async move {
                    l.set(l.get() + 1);
                    Ok(Value::Nil)
                }
            }
        });
        app_function(&host, "app.now", move |_: Value| {
            n.set(n.get() + 1);
            Value::Bool(true)
        });
        host.set_scripts(vec![Script::file("intruder", plugin)]);
        host
    });
    test.frames(2);
    assert_eq!(test.error(), None);
    // The app asked each once; the plugin (asking the same) was refused.
    assert_eq!((done.get(), later.get(), now.get()), (1, 1, 1));
}
