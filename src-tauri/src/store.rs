//! Persists small text values by key ("accounts", "theme", "app_lock").
//!
//! On Android they go to SecureStorePlugin.kt, which encrypts them with an Android Keystore key and
//! moves over what the Flet versions saved. On desktop (development) they're plain files.

#[cfg(target_os = "ios")]
compile_error!("iOS needs a Keychain-backed store; the plain-file one must not be used on phones");

use tauri::{plugin::TauriPlugin, AppHandle, Manager, Wry};

#[cfg(target_os = "android")]
mod imp {
    use super::*;
    use serde::Deserialize;
    use serde_json::{json, Value};
    use tauri::plugin::PluginHandle;

    struct Secure(PluginHandle<Wry>);

    #[derive(Deserialize)]
    struct Got {
        value: Option<String>,
    }

    pub fn init() -> TauriPlugin<Wry> {
        tauri::plugin::Builder::new("secure-store")
            .setup(|app, api| {
                app.manage(Secure(api.register_android_plugin("com.mudales.otapp", "SecureStorePlugin")?));
                Ok(())
            })
            .build()
    }

    fn run(app: &AppHandle, command: &str, args: Value) -> Result<Value, String> {
        app.state::<Secure>().0.run_mobile_plugin(command, args).map_err(|e| e.to_string())
    }

    pub fn get(app: &AppHandle, key: &str) -> Result<Option<String>, String> {
        let got = run(app, "get", json!({ "key": key }))?;
        serde_json::from_value::<Got>(got).map(|g| g.value).map_err(|e| e.to_string())
    }

    pub fn set(app: &AppHandle, key: &str, value: &str) -> Result<(), String> {
        run(app, "set", json!({ "key": key, "value": value })).map(drop)
    }

    /// Copies without Android showing the text in its clipboard preview.
    pub fn copy(app: &AppHandle, text: &str) -> Result<(), String> {
        run(app, "copy", json!({ "key": "", "value": text })).map(drop)
    }

    /// Colors the system bars to match the UI.
    pub fn apply_theme(app: &AppHandle, dark: bool) -> Result<(), String> {
        run(app, "theme", json!({ "key": if dark { "dark" } else { "light" } })).map(drop)
    }
}

#[cfg(not(target_os = "android"))]
mod imp {
    use super::*;
    use std::{fs, io::ErrorKind, path::PathBuf};
    use tauri_plugin_clipboard_manager::ClipboardExt;

    pub fn init() -> TauriPlugin<Wry> {
        tauri::plugin::Builder::new("secure-store").build()
    }

    fn path(app: &AppHandle, key: &str) -> Result<PathBuf, String> {
        let dir = app.path().app_data_dir().map_err(|e| e.to_string())?;
        fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
        Ok(dir.join(format!("{key}.txt")))
    }

    pub fn get(app: &AppHandle, key: &str) -> Result<Option<String>, String> {
        match fs::read_to_string(path(app, key)?) {
            Ok(text) => Ok(Some(text)),
            Err(e) if e.kind() == ErrorKind::NotFound => Ok(None),
            Err(e) => Err(e.to_string()),
        }
    }

    pub fn set(app: &AppHandle, key: &str, value: &str) -> Result<(), String> {
        let path = path(app, key)?;
        let tmp = path.with_extension("tmp");
        fs::write(&tmp, value).and_then(|_| fs::rename(&tmp, &path)).map_err(|e| e.to_string())
    }

    pub fn copy(app: &AppHandle, text: &str) -> Result<(), String> {
        app.clipboard().write_text(text).map_err(|e| e.to_string())
    }

    pub fn apply_theme(_: &AppHandle, _: bool) -> Result<(), String> {
        Ok(())
    }
}

pub use imp::*;
