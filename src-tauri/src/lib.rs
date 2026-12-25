//! The app's state and the commands the UI calls. Secrets stay on this side: the UI only gets
//! current codes, and QR drawings when the user asks to export.

mod accounts;
mod backup;
mod qr;
mod store;

use accounts::{build_migration_uris, decode_store, encode_store, merge, parse_any, Account};
use data_encoding::BASE64;
use serde::{Deserialize, Serialize};
use std::{
    io::Write,
    sync::{
        atomic::{AtomicBool, Ordering::SeqCst},
        Mutex, MutexGuard,
    },
    time::{Duration, SystemTime, UNIX_EPOCH},
};
use tauri::{command, AppHandle, State};
use tauri_plugin_clipboard_manager::ClipboardExt;
use tauri_plugin_dialog::DialogExt;
use tauri_plugin_fs::FsExt;

/// Time in the background before the app locks again.
const RELOCK_AFTER: Duration = Duration::from_secs(30);
const LOCK_SUPPORTED: bool = cfg!(target_os = "android");

type Reply = Result<String, String>;

#[derive(Default)]
struct Model {
    loaded: bool,
    accounts: Vec<Account>,
    /// Set when stored accounts exist but can't be read. Nothing is saved then, or we'd
    /// overwrite whatever is there.
    load_error: Option<String>,
    theme: Option<String>,
    lock_enabled: bool,
    locked: bool,
    /// Wall clock, because the monotonic one stops while the phone sleeps.
    hidden_at: Option<SystemTime>,
}

impl Model {
    fn load(&mut self, app: &AppHandle) {
        self.loaded = true;
        match store::get(app, "accounts").and_then(|t| t.map_or(Ok(vec![]), |t| decode_store(&t))) {
            Ok(accounts) => self.accounts = accounts,
            Err(e) => self.load_error = Some(e),
        }
        self.theme = store::get(app, "theme").unwrap_or_default();
        // If the setting can't be read, stay on the safe side and lock
        self.lock_enabled = LOCK_SUPPORTED
            && store::get(app, "app_lock").map_or(true, |v| v.as_deref() == Some("on"));
        self.locked = self.lock_enabled;
    }

    fn relock_if_due(&mut self) {
        if let Some(t) = self.hidden_at {
            // A clock set backwards counts as elapsed
            if self.lock_enabled && t.elapsed().map_or(true, |d| d > RELOCK_AFTER) {
                self.locked = true;
            }
        }
    }

    fn save(&self, app: &AppHandle) -> Result<(), String> {
        if self.load_error.is_some() {
            return Err("Not saved: the app couldn't read its storage at startup".into());
        }
        store::set(app, "accounts", &encode_store(&self.accounts)).map_err(|e| format!("Couldn't save: {e}"))
    }

    fn index(&self, id: &str) -> Result<usize, String> {
        self.accounts.iter().position(|a| a.name == id).ok_or("That account no longer exists".into())
    }

    /// One account, or all of them.
    fn pick(&self, id: Option<&str>) -> Result<Vec<Account>, String> {
        match id {
            Some(id) => Ok(vec![self.accounts[self.index(id)?].clone()]),
            None if self.accounts.is_empty() => Err("No accounts to export".into()),
            None => Ok(self.accounts.clone()),
        }
    }

    fn reorder(&mut self, ids: &[String]) -> Result<(), String> {
        let rank = |name: &str| ids.iter().position(|id| id == name);
        if ids.len() != self.accounts.len() || self.accounts.iter().any(|a| rank(&a.name).is_none()) {
            return Err("The list changed, try again".into());
        }
        self.accounts.sort_by_key(|a| rank(&a.name));
        Ok(())
    }

    fn rename(&mut self, id: &str, name: &str) -> Result<bool, String> {
        let (index, name) = (self.index(id)?, name.trim());
        if name.is_empty() || name == id {
            return Ok(false);
        }
        if self.index(name).is_ok() {
            return Err("An account with that name already exists".into());
        }
        self.accounts[index].name = name.into();
        Ok(true)
    }
}

#[derive(Default)]
struct App {
    model: Mutex<Model>,
    authenticating: AtomicBool,
}

impl App {
    fn model(&self) -> MutexGuard<'_, Model> {
        self.model.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn unlocked(&self) -> Result<MutexGuard<'_, Model>, String> {
        let mut m = self.model();
        m.relock_if_due();
        if m.locked {
            return Err("The app is locked".into());
        }
        Ok(m)
    }

    /// Shows the system prompt: fingerprint/face, or the phone's PIN/pattern/password.
    fn authenticate(&self, app: &AppHandle, reason: &str) -> Result<(), String> {
        if self.authenticating.swap(true, SeqCst) {
            return Err(String::new());
        }
        let result = prompt(app, reason);
        self.authenticating.store(false, SeqCst);
        result
    }

    /// Secrets leave the app (QR, file, clipboard): ask for the phone's lock if app lock is on.
    fn confirm_sensitive(&self, app: &AppHandle, reason: &str) -> Result<(), String> {
        let ask = self.unlocked()?.lock_enabled;
        if ask {
            self.authenticate(app, reason)
        } else {
            Ok(())
        }
    }

    fn add(&self, app: &AppHandle, incoming: Vec<Account>, skipped: usize) -> Reply {
        let mut m = self.model();
        let (to_add, existing) = merge(&m.accounts, incoming);
        let added = to_add.len();
        if added > 0 {
            m.accounts.extend(to_add);
            m.save(app)?;
        }
        Ok(summary(added, existing, skipped))
    }
}

fn plural(n: usize) -> String {
    format!("{n} account{}", if n == 1 { "" } else { "s" })
}

fn summary(added: usize, existing: usize, skipped: usize) -> String {
    let mut parts = vec![];
    if added > 0 {
        parts.push(format!("Added {}", plural(added)));
    }
    if existing > 0 {
        parts.push(format!("{existing} already added"));
    }
    if skipped > 0 {
        parts.push(format!("{skipped} counter-based (HOTP) skipped"));
    }
    if parts.is_empty() {
        "Nothing to add".into()
    } else {
        parts.join(", ")
    }
}

/// An empty error means the user cancelled, so the UI stays quiet.
#[cfg(target_os = "android")]
fn prompt(app: &AppHandle, reason: &str) -> Result<(), String> {
    use tauri_plugin_biometric::{AuthOptions, BiometricExt};
    let options = AuthOptions {
        allow_device_credential: true,
        title: Some("OTP App".into()),
        confirmation_required: Some(false),
        ..Default::default()
    };
    app.biometric().authenticate(reason.into(), options).map_err(|e| {
        let e = e.to_string();
        if e.contains("userCancel") || e.contains("systemCancel") || e.contains("appCancel") {
            String::new()
        } else if e.contains("passcodeNotSet") || e.contains("biometryNotEnrolled") {
            "Set a screen lock (PIN, pattern or fingerprint) on your phone first".into()
        } else {
            format!("Authentication failed: {e}")
        }
    })
}

#[cfg(not(target_os = "android"))]
fn prompt(_: &AppHandle, _: &str) -> Result<(), String> {
    Err("App lock isn't available on this device".into())
}

// All commands are async so they run off the main thread, which the Android plugins need.

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct Row {
    id: String,
    issuer: String,
    details: String,
    code: String,
    next: String,
    period: u64,
    remaining: u64,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct Snapshot {
    locked: bool,
    lock_enabled: bool,
    lock_supported: bool,
    theme: Option<String>,
    load_error: Option<String>,
    accounts: Vec<Row>,
}

#[command(async)]
fn state(app: AppHandle, s: State<App>) -> Snapshot {
    let mut m = s.model();
    if !m.loaded {
        m.load(&app);
    }
    m.relock_if_due();
    let now = SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default().as_secs();
    let visible = if m.locked { &[][..] } else { &m.accounts[..] };
    Snapshot {
        locked: m.locked,
        lock_enabled: m.lock_enabled,
        lock_supported: LOCK_SUPPORTED,
        theme: m.theme.clone(),
        load_error: m.load_error.clone(),
        accounts: visible
            .iter()
            .map(|a| {
                let period = a.period.max(1);
                Row {
                    id: a.name.clone(),
                    issuer: a.issuer.clone(),
                    details: format!("{:?} · {} digits · {}s", a.algorithm, a.digits, a.period),
                    code: a.code_at(now),
                    next: a.code_at(now + period),
                    period,
                    remaining: period - now % period,
                }
            })
            .collect(),
    }
}

#[command(async)]
fn visibility(hidden: bool, s: State<App>) {
    let mut m = s.model();
    if hidden {
        // The auth prompt itself can hide the app; ignore that
        if !s.authenticating.load(SeqCst) {
            m.hidden_at.get_or_insert_with(SystemTime::now);
        }
    } else {
        m.relock_if_due();
        m.hidden_at = None;
    }
}

#[command(async)]
fn unlock(app: AppHandle, s: State<App>) -> Result<(), String> {
    s.authenticate(&app, "Unlock to see your codes")?;
    let mut m = s.model();
    m.locked = false;
    m.hidden_at = None;
    Ok(())
}

#[command(async)]
fn toggle_lock(app: AppHandle, s: State<App>) -> Reply {
    let state = if s.unlocked()?.lock_enabled { "off" } else { "on" };
    // Ask for the phone's lock both ways, so nobody else can turn it off
    s.authenticate(&app, &format!("Confirm to turn app lock {state}"))?;
    store::set(&app, "app_lock", state)?;
    s.model().lock_enabled = state == "on";
    Ok(format!("App lock {state}"))
}

#[command(async)]
fn set_theme(dark: bool, save: bool, app: AppHandle, s: State<App>) -> Result<(), String> {
    store::apply_theme(&app, dark)?;
    if save {
        let theme = if dark { "dark" } else { "light" };
        store::set(&app, "theme", theme)?;
        s.model().theme = Some(theme.into());
    }
    Ok(())
}

#[command(async)]
fn import_text(text: String, app: AppHandle, s: State<App>) -> Reply {
    let (accounts, skipped) = parse_any(&text).map_err(|e| format!("Invalid OTP: {e}"))?;
    s.add(&app, accounts, skipped)
}

fn decode_image(base64: &str) -> Result<Vec<String>, String> {
    qr::decode(&BASE64.decode(base64.as_bytes()).map_err(|e| e.to_string())?)
}

#[command(async)]
fn import_images(images: Vec<String>, app: AppHandle, s: State<App>) -> Reply {
    let (mut accounts, mut skipped, mut problem) = (vec![], 0, None);
    for image in &images {
        match decode_image(image) {
            Err(e) => problem = Some(format!("Couldn't read the image: {e}")),
            Ok(texts) => {
                for text in texts {
                    match parse_any(&text) {
                        Ok((more, n)) => {
                            accounts.extend(more);
                            skipped += n;
                        }
                        Err(e) => problem = Some(format!("Invalid OTP: {e}")),
                    }
                }
            }
        }
    }
    if accounts.is_empty() && skipped == 0 {
        return Err(problem.unwrap_or("No QR code found in the image".into()));
    }
    let added = s.add(&app, accounts, skipped)?;
    Ok(problem.map_or(added.clone(), |p| format!("{added}. {p}")))
}

/// What a camera frame showed: no code, a code that isn't an OTP, or accounts that were added.
#[derive(Serialize)]
#[serde(tag = "status", content = "message", rename_all = "lowercase")]
enum Frame {
    None,
    Other,
    Done(String),
}

#[command(async)]
fn scan_frame(image: String, app: AppHandle, s: State<App>) -> Result<Frame, String> {
    let texts = decode_image(&image)?;
    match texts.iter().find(|t| t.to_lowercase().starts_with("otpauth")) {
        Some(text) => {
            let (accounts, skipped) = parse_any(text).map_err(|e| format!("Invalid OTP: {e}"))?;
            Ok(Frame::Done(s.add(&app, accounts, skipped)?))
        }
        None if texts.is_empty() => Ok(Frame::None),
        None => Ok(Frame::Other),
    }
}

#[command(async)]
fn clipboard_text(app: AppHandle) -> String {
    app.clipboard().read_text().unwrap_or_default()
}

#[command(async)]
fn copy_code(id: String, app: AppHandle, s: State<App>) -> Reply {
    let account = s.unlocked()?.pick(Some(&id))?.remove(0);
    let now = SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default().as_secs();
    store::copy(&app, &account.code_at(now))?;
    Ok("OTP copied to clipboard".into())
}

#[command(async)]
fn rename(id: String, name: String, app: AppHandle, s: State<App>) -> Result<(), String> {
    let mut m = s.unlocked()?;
    if m.rename(&id, &name)? {
        m.save(&app)?;
    }
    Ok(())
}

#[command(async)]
fn remove(id: String, app: AppHandle, s: State<App>) -> Result<(), String> {
    let mut m = s.unlocked()?;
    let index = m.index(&id)?;
    m.accounts.remove(index);
    m.save(&app)
}

#[command(async)]
fn reorder(ids: Vec<String>, app: AppHandle, s: State<App>) -> Result<(), String> {
    let mut m = s.unlocked()?;
    m.reorder(&ids)?;
    m.save(&app)
}

#[derive(Clone, Copy, PartialEq, Deserialize)]
#[serde(rename_all = "lowercase")]
enum Format {
    /// otpauth:// links, one per account. Any authenticator reads them.
    Standard,
    /// otpauth-migration:// links, up to 10 accounts each.
    Google,
}

type LabelledUris = Vec<(String, String)>;

/// Returns (label, uri) pairs, and the names Google's format can't hold.
fn export_uris(accounts: &[Account], format: Format) -> Result<(LabelledUris, Vec<String>), String> {
    if format == Format::Standard {
        return Ok((accounts.iter().map(|a| (a.name.clone(), a.to_uri())).collect(), vec![]));
    }
    let uris = build_migration_uris(accounts);
    if uris.is_empty() {
        return Err("Google Authenticator only supports 30-second codes with 6 or 8 digits. Use the standard format".into());
    }
    let total = uris.len();
    let labelled = uris.into_iter().enumerate().map(|(i, u)| (format!("Code {} of {total}", i + 1), u));
    let left_out = accounts.iter().filter(|a| !a.migration_compatible()).map(|a| a.name.clone());
    Ok((labelled.collect(), left_out.collect()))
}

#[derive(Serialize)]
struct Code {
    label: String,
    svg: String,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct QrExport {
    codes: Vec<Code>,
    left_out: Vec<String>,
}

#[command(async)]
fn export_qr(id: Option<String>, format: Format, app: AppHandle, s: State<App>) -> Result<QrExport, String> {
    let accounts = s.unlocked()?.pick(id.as_deref())?;
    let (uris, left_out) = export_uris(&accounts, format)?;
    s.confirm_sensitive(&app, "Confirm to show the QR code")?;
    let codes = uris
        .into_iter()
        .map(|(label, uri)| Ok(Code { label, svg: qr::to_svg(&uri)? }))
        .collect::<Result<_, String>>()?;
    Ok(QrExport { codes, left_out })
}

#[command(async)]
fn export_text(id: Option<String>, format: Format, to_file: bool, app: AppHandle, s: State<App>) -> Reply {
    let accounts = s.unlocked()?.pick(id.as_deref())?;
    let (uris, left_out) = export_uris(&accounts, format)?;
    s.confirm_sensitive(&app, "Confirm to export your accounts")?;
    let text = uris.into_iter().map(|(_, uri)| uri).collect::<Vec<_>>().join("\n");
    let done = plural(accounts.len() - left_out.len());
    let note = if left_out.is_empty() { String::new() } else { format!(". Not included: {}", left_out.join(", ")) };
    if !to_file {
        store::copy(&app, &text)?;
        return Ok(format!("Copied {done}{note}"));
    }
    let kind = if format == Format::Google { "google-migration" } else { "export" };
    if save_file(&app, &format!("otapp-{kind}-{}.txt", today()), text.as_bytes())? {
        Ok(format!("Exported {done}{note}"))
    } else {
        Err(String::new())
    }
}

fn today() -> String {
    chrono::Local::now().format("%Y-%m-%d").to_string()
}

/// Asks where to save. Returns false if the user cancelled.
fn save_file(app: &AppHandle, name: &str, data: &[u8]) -> Result<bool, String> {
    let Some(path) = app.dialog().file().set_file_name(name).blocking_save_file() else {
        return Ok(false);
    };
    let mut options = tauri_plugin_fs::OpenOptions::new();
    options.write(true).create(true).truncate(true);
    app.fs()
        .open(path, options)
        .and_then(|mut f| f.write_all(data).and_then(|_| f.flush()))
        .map_err(|e| format!("Couldn't write the file: {e}"))?;
    Ok(true)
}

#[command(async)]
fn backup(password: String, app: AppHandle, s: State<App>) -> Reply {
    let accounts = s.unlocked()?.pick(None)?;
    s.confirm_sensitive(&app, "Confirm to back up your accounts")?;
    let data = backup::encrypt(&accounts, &password)?;
    if save_file(&app, &format!("otapp-backup-{}.otapp", today()), &data)? {
        Ok(format!("Backed up {}", plural(accounts.len())))
    } else {
        Err(String::new())
    }
}

#[command(async)]
fn restore(data: String, password: String, app: AppHandle, s: State<App>) -> Reply {
    let data = BASE64.decode(data.as_bytes()).map_err(|e| e.to_string())?;
    s.add(&app, backup::decrypt(&data, &password)?, 0)
}

#[command(async)]
fn exit(app: AppHandle) {
    app.exit(0);
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    let builder = tauri::Builder::default()
        .plugin(tauri_plugin_clipboard_manager::init())
        .plugin(tauri_plugin_dialog::init())
        .plugin(tauri_plugin_fs::init())
        .plugin(store::init());
    #[cfg(target_os = "android")]
    let builder = builder.plugin(tauri_plugin_biometric::init());
    builder
        .manage(App::default())
        .invoke_handler(tauri::generate_handler![
            state, visibility, unlock, toggle_lock, set_theme, import_text, import_images, scan_frame,
            clipboard_text, copy_code, rename, remove, reorder, export_qr, export_text, backup, restore, exit
        ])
        .run(tauri::generate_context!())
        .expect("error while running OTP App");
}

#[cfg(test)]
mod tests {
    use super::*;

    fn model() -> Model {
        let accounts = ["a", "b", "c"].iter().map(|n| Account::new(*n, "JBSWY3DPEHPK3PXP")).collect();
        Model { accounts, ..Default::default() }
    }

    #[test]
    fn reorder_needs_the_same_accounts() {
        let mut m = model();
        let ids = |s: &str| s.chars().map(String::from).collect::<Vec<_>>();
        m.reorder(&ids("cab")).unwrap();
        assert_eq!(m.accounts.iter().map(|a| a.name.as_str()).collect::<String>(), "cab");
        assert!(m.reorder(&ids("ca")).is_err() && m.reorder(&ids("cax")).is_err() && m.reorder(&ids("cca")).is_err());
    }

    #[test]
    fn rename_rejects_taken_names() {
        let mut m = model();
        assert_eq!(m.rename("a", " z "), Ok(true));
        assert_eq!(m.rename("z", " "), Ok(false));
        assert!(m.rename("z", "b").is_err() && m.rename("gone", "q").is_err());
    }

    #[test]
    fn relocks_only_after_the_delay() {
        let mut m = Model { lock_enabled: true, hidden_at: Some(SystemTime::now()), ..model() };
        m.relock_if_due();
        assert!(!m.locked);
        m.hidden_at = Some(SystemTime::now() - RELOCK_AFTER * 2);
        m.relock_if_due();
        assert!(m.locked);
        let mut off = Model { hidden_at: m.hidden_at, ..model() };
        off.relock_if_due();
        assert!(!off.locked);
    }

    #[test]
    fn exports_one_or_all_in_both_formats() {
        let mut m = model();
        m.accounts[2].period = 60;
        for format in [Format::Standard, Format::Google] {
            let (uris, _) = export_uris(&m.pick(Some("a")).unwrap(), format).unwrap();
            assert_eq!(uris.len(), 1);
            assert_eq!(parse_any(&uris[0].1).unwrap().0, m.accounts[..1]);
        }
        let (standard, left_out) = export_uris(&m.pick(None).unwrap(), Format::Standard).unwrap();
        assert_eq!((standard.len(), left_out.len()), (3, 0));
        let (google, left_out) = export_uris(&m.pick(None).unwrap(), Format::Google).unwrap();
        assert_eq!((google.len(), left_out), (1, vec!["c".to_string()]));
        assert!(export_uris(&m.pick(Some("c")).unwrap(), Format::Google).is_err());
    }
}
