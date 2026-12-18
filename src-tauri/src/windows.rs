use crate::{
    desktop_edge,
    desktop_geometry::WorkArea,
    panel::{EdgePosition, EdgeStyle, Preferences},
    store::{err, AppResult},
    Core,
};
use std::{
    sync::atomic::{AtomicU64, Ordering},
    time::{Duration, Instant},
};
use tauri::{
    AppHandle, Emitter, LogicalSize, Manager, WebviewUrl, WebviewWindow, WebviewWindowBuilder,
};

#[derive(Default)]
pub struct Visibility {
    pub hidden: bool,
    pub panel_locked: bool,
    pub(crate) edge_hover_block: Option<std::time::Instant>,
    pub docked: bool,
    pub dialog: bool,
    pub monitors: String,
    pub ready: std::collections::HashMap<String, std::time::Instant>,
    pub(crate) market_frames: std::collections::HashMap<String, Instant>,
    pub(crate) market_previews:
        std::collections::HashMap<String, (Instant, crate::market_frame::Preview)>,
    pub failed: std::collections::HashMap<String, String>,
    pub(crate) panel_view: Option<PanelView>,
    pub(crate) panel_parked: bool,
    pub(crate) panel_cycle: u64,
    pub panel_target: Option<String>,
    pub panel_scroll: std::collections::HashMap<Option<String>, PanelScroll>,
}

pub(crate) struct PanelView {
    pub(crate) id: String,
    ready_at: Option<Instant>,
    accepts_chart_click: bool,
    chart_click: Option<MarketChartClick>,
}

struct MarketChartClick {
    instance: String,
    key: crate::alerts::MarketKey,
    early: Option<crate::market_frame::EarlyDetail>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct PanelScroll {
    left: f64,
    top: f64,
}

#[derive(serde::Deserialize)]
#[serde(tag = "event", rename_all = "camelCase")]
pub enum PanelViewUpdate {
    Ready,
    Scroll {
        group: Option<String>,
        position: PanelScroll,
    },
}

impl Visibility {
    fn clear_panel_previews(&mut self) {
        self.market_previews
            .retain(|key, _| !key.starts_with("panel/"));
    }

    pub fn update_panel_view(&mut self, id: &str, update: PanelViewUpdate) -> AppResult<()> {
        let Some(view) = self.panel_view.as_mut().filter(|view| view.id == id) else {
            return Ok(());
        };
        match update {
            PanelViewUpdate::Ready => {
                view.ready_at.get_or_insert_with(Instant::now);
            }
            PanelViewUpdate::Scroll { group, position } => {
                if ![position.left, position.top]
                    .iter()
                    .all(|value| value.is_finite() && *value >= 0.)
                {
                    return Err("面板滚动位置无效".into());
                }
                if self.panel_scroll.insert(group, position) != Some(position) {
                    self.clear_panel_previews();
                }
            }
        }
        Ok(())
    }
}

// 最低位表示面板在前台。代次隔离旧点击和旧收起计时。
static PANEL_SCENE: AtomicU64 = AtomicU64::new(0);

pub(crate) fn panel_scene() -> u64 {
    PANEL_SCENE.load(Ordering::Acquire)
}

pub(crate) fn scene_is_foreground(scene: u64) -> bool {
    scene & 1 != 0
}

fn set_panel_foreground(foreground: bool) {
    let next = (panel_scene().wrapping_add(2) & !1) | u64::from(foreground);
    PANEL_SCENE.store(next, Ordering::Release);
}

const PANEL_DISMISS_DELAY: Duration = Duration::from_secs(3);
pub(crate) const PANEL_RETAIN_TIME: Duration = Duration::from_secs(5);

fn panel_parked(app: &AppHandle) -> bool {
    app.state::<Core>()
        .visibility
        .lock()
        .is_ok_and(|state| state.panel_parked)
}

pub(crate) fn open_panel_window(app: &AppHandle) -> Option<WebviewWindow> {
    app.get_webview_window("panel")
        .filter(|_| !panel_parked(app))
}

#[derive(Clone, Copy, Default)]
enum PanelPresence {
    #[default]
    Unseen,
    Present,
    Left(Instant),
}

impl PanelPresence {
    fn update(&mut self, present: bool, now: Instant) -> bool {
        if present {
            *self = Self::Present;
        } else if matches!(self, Self::Present) {
            *self = Self::Left(now);
        }
        matches!(self, Self::Left(since) if now.duration_since(*since) >= PANEL_DISMISS_DELAY)
    }
}

fn watch_panel_dismissal(w: &WebviewWindow, pointer_started_inside: bool) -> AppResult<()> {
    let app = w.app_handle().clone();
    let raw = native::handle(w)?;
    let scene = panel_scene();
    let mut pointer = PanelPresence::default();
    let mut focus = PanelPresence::default();
    pointer.update(pointer_started_inside, Instant::now());
    tauri::async_runtime::spawn(async move {
        while panel_scene() == scene && native::owned_alive(raw) {
            if let Ok((inside, focused)) = native::panel_presence(raw) {
                let now = Instant::now();
                let mouse_elapsed = pointer.update(inside, now);
                let focus_elapsed = focus.update(focused, now);
                if mouse_elapsed || focus_elapsed {
                    let handle = app.clone();
                    let result = tauri::async_runtime::spawn_blocking(move || {
                        serialized(&handle, |app| {
                            if panel_scene() != scene || !native::owned_alive(raw) {
                                return Ok(true);
                            }
                            let (inside, focused) = native::panel_presence(raw)?;
                            if (mouse_elapsed && !inside) || (focus_elapsed && !focused) {
                                collapse(app)?;
                                return Ok(true);
                            }
                            Ok(false)
                        })
                    })
                    .await
                    .map_err(err)
                    .and_then(|result| result);
                    match result {
                        Ok(true) => break,
                        Ok(false) => (),
                        Err(error) => {
                            app.state::<Core>().report(error);
                            break;
                        }
                    }
                }
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    });
    Ok(())
}

pub fn serialized<T>(
    app: &AppHandle,
    action: impl FnOnce(&AppHandle) -> AppResult<T>,
) -> AppResult<T> {
    let core = app.state::<Core>();
    let _guard = core.window_actions.lock().map_err(err)?;
    action(app)
}

// WebView2 建窗必须离开同步 IPC 和系统事件线程；同一时刻只执行一个窗口动作。
pub fn dispatch(
    app: &AppHandle,
    action: impl FnOnce(&AppHandle) -> AppResult<()> + Send + 'static,
) -> tauri::async_runtime::JoinHandle<()> {
    let handle = app.clone();
    tauri::async_runtime::spawn_blocking(move || {
        if let Err(error) = serialized(&handle, action) {
            handle.state::<Core>().report(error);
        }
    })
}

fn html_drop_for_window(store: &crate::store::Store, label: &str) -> AppResult<bool> {
    if label != "panel" && !label.starts_with("float-") {
        return Ok(false);
    }
    let db = store.db.lock().map_err(err)?;
    let mut statement = db.prepare("SELECT p.manifest FROM widget_instances i JOIN widget_packages p ON p.id=i.package_id WHERE ('float-'||i.id)=?1 OR (?1='panel' AND i.location='panel' AND i.visible=1)").map_err(err)?;
    let mut rows = statement.query([label]).map_err(err)?;
    while let Some(row) = rows.next().map_err(err)? {
        let manifest: crate::widgets::Manifest =
            serde_json::from_str(&row.get::<_, String>(0).map_err(err)?).map_err(err)?;
        if manifest
            .capabilities
            .iter()
            .any(|value| matches!(value.as_str(), "documents.user" | "documents.drop"))
        {
            return Ok(true);
        }
    }
    Ok(false)
}

fn shares_market_browser(store: &crate::store::Store, label: &str) -> AppResult<bool> {
    let Some(id) = label
        .strip_prefix("float-")
        .or_else(|| label.strip_prefix("detail-"))
    else {
        return Ok(false);
    };
    store
        .db
        .lock()
        .map_err(err)?
        .query_row(
            "SELECT EXISTS(SELECT 1 FROM widget_instances WHERE id=?1 AND package_id=?2)",
            rusqlite::params![id, crate::alert_notice::MARKET_PACKAGE],
            |row| row.get(0),
        )
        .map_err(err)
}

const MARKET_BROWSER_PROFILE: &str = "market-display";
const MARKET_WEBVIEW_PROFILE_DIR: &str = "WV2Profile_souldeskmarket";

pub(crate) async fn market_browser_usage(root: &std::path::Path) -> Option<u64> {
    fn bytes(path: &std::path::Path) -> std::io::Result<u64> {
        let metadata = match std::fs::symlink_metadata(path) {
            Ok(metadata) => metadata,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(0),
            Err(error) => return Err(error),
        };
        #[cfg(windows)]
        {
            use std::os::windows::fs::MetadataExt;
            use windows_sys::Win32::Storage::FileSystem::FILE_ATTRIBUTE_REPARSE_POINT;
            if metadata.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
                return Ok(0);
            }
        }
        if metadata.is_file() {
            return Ok(metadata.len());
        }
        if !metadata.is_dir() {
            return Ok(0);
        }
        std::fs::read_dir(path)?.try_fold(0u64, |size, entry| {
            Ok(size.saturating_add(bytes(&entry?.path())?))
        })
    }
    let root = root.join("webview");
    tauri::async_runtime::spawn_blocking(move || {
        let market = bytes(
            &root
                .join("panel")
                .join("EBWebView")
                .join(MARKET_WEBVIEW_PROFILE_DIR),
        )
        .ok()?;
        let previous = bytes(&root.join(MARKET_BROWSER_PROFILE)).ok()?;
        Some(market.saturating_add(previous))
    })
    .await
    .ok()
    .flatten()
}

pub(crate) fn build(
    app: &AppHandle,
    label: &str,
    url: String,
    width: f64,
    height: f64,
) -> AppResult<WebviewWindow> {
    let keyboard = label.starts_with("keyboard-");
    let notice = label.starts_with("island-");
    let rest = label.starts_with("break-");
    let clipboard_tool = label.starts_with("clipboard-tool-");
    let clipboard = label.starts_with("clipboard-") && !clipboard_tool;
    let surface =
        label.starts_with("float-") || label == "panel" || keyboard || notice || rest || clipboard;
    let core = app.state::<Core>();
    let theme = if label == "main" {
        crate::AppTheme::stored(&core.store).chrome()
    } else {
        tauri::Theme::Dark
    };
    // 管理窗口的 ZIP 导入和支持文档拖放的组件使用 WebView2 的网页拖放。
    let html_drop = label == "main" || html_drop_for_window(&core.store, label)?;
    let create = |directory: std::path::PathBuf| -> tauri::Result<WebviewWindow> {
        // 隔离运行连 WebView 缓存也写入本次目录，不接触正常用户数据。
        std::fs::create_dir_all(&directory)?;
        let mut builder = WebviewWindowBuilder::new(app, label, WebviewUrl::App(url.as_str().into()))
            .title(match label {
                "main" => "SoulDesk · 设置",
                "panel" => "SoulDesk · 组件面板",
                _ => "SoulDesk · 组件",
            })
            .inner_size(width, height)
            .min_inner_size(120., 80.)
            .visible(false)
            .focused(false)
            .theme(Some(theme))
            .data_directory(directory)
            .initialization_script(host_script(app))
            .initialization_script_for_all_frames("if(window!==window.top)document.addEventListener('pointerdown',event=>{if(event.isTrusted&&event.button===0){const origin=new URLSearchParams(location.search).get('hostOrigin');if(origin)parent.postMessage({type:'souldesk:user-pointer',protocol:1},origin);}},true);");
        if html_drop {
            builder = builder.disable_drag_drop_handler();
        }
        #[cfg(windows)]
        if label == "main" {
            builder = builder.drag_and_drop(false).min_inner_size(500., 390.);
        }
        if surface {
            builder = builder
                .decorations(false)
                .resizable(false)
                .shadow(false)
                .skip_taskbar(true)
                .transparent(true)
                .background_color(tauri::window::Color(0, 0, 0, 0));
        }
        if label == "panel" {
            builder = builder.always_on_top(true);
        }
        if notice {
            // 让 WebView2 直接合成透明区域，避免窗口的重定向位图露出矩形底色。
            #[cfg(windows)]
            {
                builder = builder.no_redirection_bitmap(true);
            }
            builder = builder
                .always_on_top(true)
                .focusable(false)
                .min_inner_size(120., 1.);
        }
        if rest {
            builder = builder.always_on_top(true).focusable(true);
        }
        if keyboard {
            builder = builder.always_on_top(true).focusable(false);
        }
        if clipboard {
            builder = builder
                .always_on_top(true)
                .focusable(true)
                .min_inner_size(120., 1.);
        }
        builder.build()
    };
    let shared_notice = notice && app.get_webview_window("edge").is_some();
    let panel_shares_browser = label == "panel"
        && app.get_webview_window("edge").is_some()
        && core
            .integration
            .as_ref()
            .is_some_and(crate::integration::Config::market_panel_shared_browser);
    let directory = |profile: &str| core.store.root.join("webview").join(profile);
    let shared_market = !core
        .integration
        .as_ref()
        .is_some_and(crate::integration::Config::isolated_market_display_profile)
        && shares_market_browser(&core.store, label)?;
    let market_profile_in_panel = cfg!(windows)
        && shared_market
        && !core
            .integration
            .as_ref()
            .is_some_and(crate::integration::Config::separate_market_panel_browser);
    let settings_profile_in_panel = cfg!(windows)
        && label == "main"
        && core
            .integration
            .as_ref()
            .and_then(crate::integration::Config::market_settings_browser)
            != Some(false);
    let profile = if shared_notice {
        "edge"
    } else if notice && core.market_role.is_notifier() {
        "market-notification-overlay"
    } else if notice {
        "notification-overlay"
    } else if market_profile_in_panel || settings_profile_in_panel {
        "panel"
    } else if shared_market {
        MARKET_BROWSER_PROFILE
    } else {
        label
    };
    let result = create(if panel_shares_browser {
        edge_browser_directory(app)?
    } else {
        directory(profile)
    });
    #[cfg(windows)]
    let result = match result {
        Err(tauri::Error::Runtime(error)) if market_profile_in_panel => {
            core.log_error(&format!("行情浏览器配置不可用，改用独立目录：{error}"));
            create(directory(MARKET_BROWSER_PROFILE))
        }
        Err(tauri::Error::Runtime(error)) if settings_profile_in_panel => {
            core.log_error(&format!(
                "设置窗口共享浏览器配置不可用，改用独立目录：{error}"
            ));
            create(directory("main"))
        }
        result => result,
    };
    #[cfg(windows)]
    let result = match result {
        Err(tauri::Error::Runtime(error))
            if shared_notice && error.to_string().contains("HRESULT(0x8007139F)") =>
        {
            create(directory("notification-overlay"))
        }
        Err(tauri::Error::Runtime(error))
            if shared_market && error.to_string().contains("HRESULT(0x8007139F)") =>
        {
            core.log_error("行情共用浏览器环境暂不可用，当前窗口使用独立目录");
            create(directory(label))
        }
        Err(tauri::Error::Runtime(error))
            if label == "main" && error.to_string().contains("HRESULT(0x8007139F)") =>
        {
            // WebView2 拒绝复用现有环境时，设置窗口可使用单独的缓存目录。
            let window = create(directory("main-recovery")).map_err(|retry| {
                format!("设置窗口 WebView2 初始化失败：{error}；备用目录初始化失败：{retry}")
            })?;
            core.log_error(&format!("设置窗口已通过备用 WebView2 目录打开：{error}"));
            Ok(window)
        }
        result => result,
    };
    let w = result.map_err(err)?;
    if label.starts_with("detail-")
        && core
            .integration
            .as_ref()
            .is_some_and(crate::integration::Config::market_native_frame)
    {
        crate::integration::observe_market_view(
            label,
            "host.detailWebviewReady",
            &serde_json::Value::Null,
        );
    }
    if surface {
        native::prepare(&w)?;
    }
    if label == "panel" {
        if let Err(e) = native::persistent_acrylic(&w) {
            let _ = w.destroy();
            return Err(e);
        }
    }
    if label == "main" {
        restore_geometry(&w)?;
    }
    Ok(w)
}

pub fn save_geometry(w: &WebviewWindow) -> AppResult<()> {
    if w.label() != "main" && !w.label().starts_with("float-") {
        return Ok(());
    }
    if w.is_minimized().map_err(err)? || w.is_maximized().map_err(err)? {
        return Ok(());
    }
    let scale = w.scale_factor().map_err(err)?;
    let (x, y, width, height) = if w.label().starts_with("float-") {
        let r = native::describe(w);
        let r = &r["rect"];
        (
            r["left"].as_i64().ok_or("无法读取桌面位置")? as f64,
            r["top"].as_i64().ok_or("无法读取桌面位置")? as f64,
            r["width"].as_u64().ok_or("无法读取桌面尺寸")? as f64,
            r["height"].as_u64().ok_or("无法读取桌面尺寸")? as f64,
        )
    } else {
        let p = w.outer_position().map_err(err)?;
        let sz = w.inner_size().map_err(err)?;
        (p.x as f64, p.y as f64, sz.width as f64, sz.height as f64)
    };
    w.state::<Core>().store.save_window_layout(w.label(),&serde_json::json!({"x":x/scale,"y":y/scale,"width":width/scale,"height":height/scale,"scale":scale,"pinned":if w.label().starts_with("float-"){native::describe(w)["topmost"]==true}else{false}}))
}
fn restore_geometry(w: &WebviewWindow) -> AppResult<()> {
    if let Some(g) = w.state::<Core>().store.window_layout(w.label())? {
        let num = |key: &str| {
            g[key]
                .as_f64()
                .filter(|n| n.is_finite())
                .ok_or("保存的窗口几何无效")
        };
        let (width, height, scale) = (num("width")?, num("height")?, num("scale")?);
        if !(80.0..=16384.).contains(&width)
            || !(80.0..=16384.).contains(&height)
            || !(0.5..=8.).contains(&scale)
        {
            return Err("保存的窗口尺寸无效".into());
        }
        w.set_size(LogicalSize::new(width, height)).map_err(err)?;
        w.set_position(tauri::PhysicalPosition::new(
            (num("x")? * scale) as i32,
            (num("y")? * scale) as i32,
        ))
        .map_err(err)?;
    }
    clamp(w)
}

pub fn queue_geometry_save(window: &tauri::Window) {
    if window.label() != "main" && !window.label().starts_with("float-") {
        return;
    }
    let app = window.app_handle().clone();
    let label = window.label().to_owned();
    let generation = {
        let core = app.state::<Core>();
        let Ok(mut values) = core.geometry_versions.lock() else {
            return;
        };
        let value = values.entry(label.clone()).or_insert(0);
        *value += 1;
        *value
    };
    app.state::<Core>()
        .window_tasks
        .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    tauri::async_runtime::spawn(async move {
        tokio::time::sleep(Duration::from_millis(350)).await;
        dispatch(&app, move |app| {
            let result = (|| -> AppResult<()> {
                let current = app
                    .state::<Core>()
                    .geometry_versions
                    .lock()
                    .map_err(err)?
                    .get(&label)
                    .copied();
                if current == Some(generation) {
                    if let Some(window) = app.get_webview_window(&label) {
                        save_geometry(&window)?;
                    }
                }
                Ok(())
            })();
            app.state::<Core>()
                .window_tasks
                .fetch_sub(1, std::sync::atomic::Ordering::Relaxed);
            result
        });
    });
}

pub fn save_all_geometry(app: &AppHandle) -> AppResult<()> {
    for window in app.webview_windows().values() {
        save_geometry(window)?;
    }
    Ok(())
}

pub(crate) fn quit(app: &AppHandle) -> AppResult<()> {
    crate::component_lifecycle::before_exit(app);
    let core = app.state::<Core>();
    if let Err(error) = save_all_geometry(app) {
        core.report(format!("退出时保存窗口布局失败：{error}"));
    }
    if core.market_role.is_desktop() {
        crate::market_runtime::stop(&core.store)?;
    }
    crate::component_lifecycle::after_geometry_saved(app);
    crate::integration::trace_lifecycle(
        app,
        serde_json::json!({"event":"explicit-exit-start","code":0,"action":"tray-quit"}),
    );
    app.exit(0);
    crate::integration::trace_lifecycle(
        app,
        serde_json::json!({"event":"explicit-exit-enqueued","code":0}),
    );
    Ok(())
}

// 只能从后台命令/窗口协调工作线程调用；destroy() 返回时管理器可能仍持有旧句柄。
pub fn destroy_window(app: &AppHandle, label: &str) -> AppResult<()> {
    if let Some(window) = app.get_webview_window(label) {
        window.destroy().map_err(err)?;
        let deadline = std::time::Instant::now() + Duration::from_secs(3);
        while app.get_webview_window(label).is_some() {
            if std::time::Instant::now() >= deadline {
                return Err(format!("窗口 {label} 销毁确认超时，未复用旧句柄"));
            }
            std::thread::sleep(Duration::from_millis(10));
        }
    }
    Ok(())
}

pub(crate) const SILENT_STARTUP: &str = "silent_startup";

pub(crate) fn silent_startup(store: &crate::store::Store) -> bool {
    store.preference(SILENT_STARTUP).as_deref() != Some("false")
}

#[cfg(windows)]
pub fn autostart_enabled() -> AppResult<bool> {
    use winreg::{
        enums::{HKEY_CURRENT_USER, KEY_READ},
        RegKey,
    };
    let key = match RegKey::predef(HKEY_CURRENT_USER).open_subkey_with_flags(
        "Software\\Microsoft\\Windows\\CurrentVersion\\Run",
        KEY_READ,
    ) {
        Ok(key) => key,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(false),
        Err(e) => return Err(err(e)),
    };
    match key.get_value::<String, _>("SoulDesk") {
        Ok(value) => Ok(value == autostart_command()?),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(false),
        Err(e) => Err(err(e)),
    }
}
#[cfg(windows)]
fn autostart_command() -> AppResult<String> {
    Ok(format!(
        "\"{}\"",
        std::env::current_exe()
            .map_err(err)?
            .to_str()
            .ok_or("程序路径编码无效")?
    ))
}
#[cfg(windows)]
pub fn set_autostart(enabled: bool) -> AppResult<()> {
    use winreg::{enums::HKEY_CURRENT_USER, RegKey};
    let (key, _) = RegKey::predef(HKEY_CURRENT_USER)
        .create_subkey("Software\\Microsoft\\Windows\\CurrentVersion\\Run")
        .map_err(err)?;
    if enabled {
        key.set_value("SoulDesk", &autostart_command()?)
            .map_err(err)
    } else {
        match key.delete_value("SoulDesk") {
            Ok(()) => Ok(()),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
            Err(e) => Err(err(e)),
        }
    }
}
#[cfg(not(windows))]
pub fn autostart_enabled() -> AppResult<bool> {
    Err("当前平台未实现登录启动".into())
}
#[cfg(not(windows))]
pub fn set_autostart(_: bool) -> AppResult<()> {
    Err("当前平台未实现登录启动".into())
}

pub(crate) fn host_script(app: &AppHandle) -> String {
    let core = app.state::<Core>();
    let mut origins = vec![
        "http://tauri.localhost".to_owned(),
        "https://tauri.localhost".to_owned(),
        "tauri://localhost".to_owned(),
    ];
    if let Some(url) = &app.config().build.dev_url {
        origins.push(url.origin().ascii_serialization());
    }
    let theme = crate::AppTheme::stored(&core.store).id();
    format!("if(window.top===window&&{}.includes(location.origin)){{Object.defineProperties(window,{{__SOULDESK_HOST_TOKEN__:{{value:{}}},__SOULDESK_APP_THEME__:{{value:{theme:?}}}}});}}",serde_json::to_string(&origins).unwrap(),serde_json::to_string(&core.host_token).unwrap())
}
pub fn main_window(app: &AppHandle) -> AppResult<WebviewWindow> {
    if let Some(w) = app.get_webview_window("main") {
        return Ok(w);
    }
    let w = build(app, "main", "index.html".into(), 1000., 740.)?;
    clamp(&w)?;
    Ok(w)
}
/// 打开管理不解除隐藏全部，也不显示面板或独立组件。
pub fn show(app: &AppHandle, focus: bool) -> AppResult<()> {
    let w = main_window(app)?;
    if focus && w.is_minimized().map_err(err)? {
        w.unminimize().map_err(err)?;
    }
    clamp(&w)?;
    w.show().map_err(err)?;
    if focus {
        w.set_focus().map_err(err)?;
    }
    Ok(())
}
pub(crate) fn show_settings_tab(app: &AppHandle, tab: &str) -> AppResult<()> {
    if app.get_webview_window("main").is_none() {
        build(app, "main", format!("index.html?tab={tab}"), 1000., 740.)?;
    }
    show(app, true)?;
    app.emit_to("main", "host:navigate", tab).map_err(err)
}

pub fn settings(app: &AppHandle) -> AppResult<()> {
    show_settings_tab(app, "general")
}

pub(crate) fn account_settings(app: &AppHandle) -> AppResult<()> {
    show_settings_tab(app, "data")
}

pub(crate) fn component_library(app: &AppHandle) -> AppResult<()> {
    show_settings_tab(app, "library")
}

pub(crate) fn notification_history(app: &AppHandle, id: &str) -> AppResult<()> {
    if app.get_webview_window("main").is_none() {
        build(
            app,
            "main",
            format!("index.html?tab=notifications&notificationHistory={id}"),
            1000.,
            740.,
        )?;
    }
    show(app, true)?;
    app.emit_to("main", "host:notification-history", id)
        .map_err(err)
}

pub fn instance(app: &AppHandle, id: &str) -> AppResult<serde_json::Value> {
    app.state::<Core>().store.snapshot()?["instances"]
        .as_array()
        .ok_or("实例列表无效")?
        .iter()
        .find(|i| i["id"] == id)
        .cloned()
        .ok_or("实例不存在".into())
}
fn instances(app: &AppHandle) -> AppResult<Vec<serde_json::Value>> {
    Ok(app.state::<Core>().store.snapshot()?["instances"]
        .as_array()
        .ok_or("实例列表无效")?
        .clone())
}
pub(crate) fn hidden(app: &AppHandle) -> AppResult<bool> {
    let core = app.state::<Core>();
    if core.market_role.is_notifier() {
        let db = core.store.db.lock().map_err(err)?;
        Ok(crate::reminder_store::preference(&db, "hidden_all")?.as_deref() == Some("true"))
    } else {
        Ok(core.visibility.lock().map_err(err)?.hidden)
    }
}
pub fn changed(app: &AppHandle) -> AppResult<()> {
    app.emit("host:changed", ()).map_err(err)
}

pub fn release(app: &AppHandle, label: &str) -> AppResult<()> {
    release_surface(app, label, None)
}
fn take_surface_sessions(
    sessions: &mut std::collections::HashMap<String, crate::widgets::Session>,
    label: &str,
    instance: Option<&str>,
) -> std::collections::HashSet<String> {
    let removed = sessions
        .iter()
        .filter(|(_, session)| {
            session.window == label && instance.is_none_or(|id| session.instance == id)
        })
        .map(|(token, _)| token.clone())
        .collect::<std::collections::HashSet<_>>();
    sessions.retain(|token, _| !removed.contains(token));
    removed
}
fn release_surface(app: &AppHandle, label: &str, instance: Option<&str>) -> AppResult<()> {
    release_surface_sessions(app, label, instance, false)
}

fn release_surface_sessions(
    app: &AppHandle,
    label: &str,
    instance: Option<&str>,
    retain_shell: bool,
) -> AppResult<()> {
    let core = app.state::<Core>();
    let mut sessions = core.sessions.0.lock().map_err(err)?;
    let removed = take_surface_sessions(&mut sessions, label, instance);
    if !removed.is_empty() {
        core.business
            .charts
            .view_waits
            .retain(|owner| !removed.contains(owner));
    }
    core.coin_live.release_owners(&removed)?;
    core.business
        .subscriptions
        .lock()
        .map_err(err)?
        .retain(|_, s| !removed.contains(&s.owner));
    let mut state = core.visibility.lock().map_err(err)?;
    let key = instance.map(|id| format!("{label}/{id}"));
    let keep = |candidate: &String| {
        key.as_ref().map_or_else(
            || !candidate.starts_with(&format!("{label}/")),
            |key| candidate != key,
        )
    };
    state.ready.retain(|key, _| keep(key));
    state.market_frames.retain(|key, _| keep(key));
    state.market_previews.retain(|key, _| keep(key));
    state.failed.retain(|key, _| keep(key));
    if instance.is_none() && label == "panel" && !retain_shell {
        state.panel_view = None;
        state.panel_parked = false;
    }
    Ok(())
}
fn dispose(app: &AppHandle, label: &str) -> AppResult<()> {
    release(app, label)?;
    destroy_window(app, label)
}
pub(crate) fn keyboard_close(app: &AppHandle, id: &str) -> AppResult<()> {
    dispose(app, &format!("keyboard-{id}"))
}
pub(crate) fn clipboard_close(app: &AppHandle, label: &str) -> AppResult<()> {
    if !label.starts_with("clipboard-") {
        return Err("CAPABILITY_DENIED: 非剪切板窗口".into());
    }
    app.state::<Core>().clipboard.closed(label);
    let core = app.state::<Core>();
    core.ai.close_tool(&core.store, label)?;
    dispose(app, label)
}
pub(crate) fn clipboard_tool_show(
    app: &AppHandle,
    p: &crate::clipboard_tools::Tool,
) -> AppResult<()> {
    let core = app.state::<Core>();
    if !core.ai.current_tool(&core.store, &p.label, &p.instance) {
        return Err("PRESENTATION_EXPIRED: 工具已撤销".into());
    }
    let result = (|| {
        let (width, height, page) = match p.kind {
            crate::clipboard_tools::Kind::Settings => (560., 560., "clipboard-settings"),
            crate::clipboard_tools::Kind::Mindmap => (820., 680., "clipboard-ai-mindmap"),
            crate::clipboard_tools::Kind::Translate => (720., 560., "clipboard-ai-translate"),
        };
        let w = build(
            app,
            &p.label,
            format!("index.html?clipboardPopup={}&page={page}", p.instance),
            width,
            height,
        )?;
        w.center().map_err(err)?;
        wait_ready(app, &p.label, &p.instance)?;
        if !core.ai.current_tool(&core.store, &p.label, &p.instance) {
            return Err("PRESENTATION_EXPIRED: 工具已撤销".into());
        }
        native::show(&w)?;
        w.set_focus().map_err(err)
    })();
    if result.is_err() {
        let _ = clipboard_close(app, &p.label);
    }
    result
}
pub(crate) fn clipboard_show(
    app: &AppHandle,
    p: &crate::clipboard_surface::Popup,
) -> AppResult<()> {
    use crate::clipboard_surface::Kind;
    let core = app.state::<Core>();
    if !core.clipboard.current_window(&p.label, &p.instance) || hidden(app)? {
        return Err("PRESENTATION_EXPIRED: 剪切板窗口已撤销".into());
    }
    if app.get_webview_window(&p.label).is_some() {
        return Ok(());
    }
    let result = (|| {
        let (width, height, page) = if p.kind == Kind::History {
            (500., 400., "clipboard-history")
        } else {
            (700., 54., "clipboard-search")
        };
        let w = build(
            app,
            &p.label,
            format!("index.html?clipboardPopup={}&page={page}", p.instance),
            width,
            height,
        )?;
        #[cfg(windows)]
        let owner = w.hwnd().map_err(err)?.0 as usize;
        #[cfg(not(windows))]
        let owner = 0;
        core.clipboard.attach_window(&core.store, p, owner)?;
        let a = area(app, true)?;
        let scale = a.scale_factor;
        let width = (width * scale).round().min(a.width as f64).max(1.) as u32;
        let height = (height * scale).round().min(a.height as f64).max(1.) as u32;
        let x = a.left + (a.width as i32 - width as i32) / 2;
        let y = if p.kind == Kind::History {
            a.top
                + (a.height as i32 - height as i32 - (a.height as f64 * 0.05).round() as i32).max(0)
        } else {
            a.top
        };
        w.set_position(tauri::PhysicalPosition::new(x, y))
            .map_err(err)?;
        w.set_size(tauri::PhysicalSize::new(width, height))
            .map_err(err)?;
        wait_ready(app, &p.label, &p.instance)?;
        core.clipboard.show_window(&core.store, p, || {
            native::show(&w)?;
            if p.kind == Kind::History {
                w.set_focus().map_err(err)?;
            }
            Ok(())
        })
    })();
    if result.is_err() {
        core.clipboard.closed(&p.label);
        let _ = dispose(app, &p.label);
    }
    result
}
pub(crate) fn reminder_reconcile(
    app: &AppHandle,
    surface: crate::reminder_engine::Surface,
    target: Option<crate::reminder_engine::Target>,
) -> AppResult<()> {
    use crate::reminder_engine::Surface;
    let core = app.state::<Core>();
    if core.reminders.target(surface) != target {
        return Ok(());
    }
    if surface == Surface::Notice {
        return island_reconcile(app, target);
    }
    // 最新代次清理同类旧窗，过期清理任务即使被跳过也不会留下旧显示层。
    for label in app
        .webview_windows()
        .keys()
        .filter(|label| label.starts_with("break-"))
        .cloned()
        .collect::<Vec<_>>()
    {
        dispose(app, &label)?;
    }
    let Some(target) = target else {
        return Ok(());
    };
    if core.reminders.target(surface).as_ref() != Some(&target) || hidden(app)? {
        return Ok(());
    }
    let label = target.rest_label();
    let result = (|| {
        let w = build(
            app,
            &label,
            format!("index.html?breakOverlay={}", target.owner),
            350.,
            240.,
        )?;
        let area = area(app, false)?;
        w.set_position(tauri::PhysicalPosition::new(area.left, area.top))
            .map_err(err)?;
        w.set_fullscreen(true).map_err(err)?;
        wait_ready(app, &label, &target.owner)?;
        core.reminders.show_target(app, &target, &label, || {
            w.show().map_err(err)?;
            w.set_focus().map_err(err)
        })
    })();
    if let Err(error) = result {
        if core.reminders.target(surface).as_ref() == Some(&target) {
            core.reminders.failed(app, &target, error.clone());
        }
        let _ = dispose(app, &label);
        if error.starts_with("SESSION_EXPIRED:") {
            return Ok(());
        }
        return Err(error);
    }
    Ok(())
}

const ISLAND_WIDTH: u32 = 350;
const ISLAND_POSITION: &str = "notification.island.position";

#[derive(serde::Serialize, serde::Deserialize)]
struct IslandPosition {
    monitor: Option<String>,
    monitor_origin: (i32, i32),
    left: f64,
    top: f64,
}

fn island_geometry(
    area: WorkArea,
    height: u32,
    offset: Option<(f64, f64)>,
) -> (i32, i32, u32, u32) {
    let scaled = |size: u32| (f64::from(size) * area.scale_factor).round().max(1.) as u32;
    let width = scaled(ISLAND_WIDTH).min(area.width);
    let height = scaled(height).min(area.height);
    let max_x = f64::from(area.width - width);
    let max_y = f64::from(area.height - height);
    let (x, y) = offset
        .map(|(x, y)| (x * area.scale_factor, y * area.scale_factor))
        .unwrap_or((max_x / 2., 12. * area.scale_factor));
    (
        area.left + x.clamp(0., max_x).round() as i32,
        area.top + y.clamp(0., max_y).round() as i32,
        width,
        height,
    )
}

fn saved_island_geometry(app: &AppHandle, height: u32) -> AppResult<(i32, i32, u32, u32)> {
    let core = app.state::<Core>();
    if let Some(position) = core
        .store
        .preference(ISLAND_POSITION)
        .and_then(|value| serde_json::from_str::<IslandPosition>(&value).ok())
    {
        if let Some(monitor) = app
            .available_monitors()
            .map_err(err)?
            .into_iter()
            .find(|monitor| {
                if let Some(name) = &position.monitor {
                    monitor.name() == Some(name)
                } else {
                    (monitor.position().x, monitor.position().y) == position.monitor_origin
                }
            })
        {
            return Ok(island_geometry(
                work_area(&monitor),
                height,
                Some((position.left, position.top)),
            ));
        }
    }
    Ok(island_geometry(area(app, false)?, height, None))
}

pub(crate) fn drag_island(
    app: &AppHandle,
    window: &WebviewWindow,
    press: native::EdgePress,
) -> AppResult<bool> {
    use crate::reminder_engine::Surface;
    let core = app.state::<Core>();
    if hidden(app)? {
        return Ok(true);
    }
    let Some(target) = core.reminders.target(Surface::Notice) else {
        return Ok(true);
    };
    let initial = window.outer_position().map_err(err)?;
    let origin = window
        .current_monitor()
        .map_err(err)?
        .or(app.primary_monitor().map_err(err)?)
        .ok_or("未找到可用显示器")?;
    let mut monitor = origin.clone();
    let initial_scale = origin.scale_factor();
    let mut position = None;
    let attempt = native::drag_panel_edge(
        native::handle(window)?,
        press,
        initial_scale,
        |start, pointer| {
            if let Some(next) = app
                .monitor_from_point(f64::from(pointer.0), f64::from(pointer.1))
                .map_err(err)?
            {
                monitor = next;
            }
            let area = work_area(&monitor);
            let attach_x = f64::from(start.0 - initial.x) / initial_scale;
            let attach_y = f64::from(start.1 - initial.y) / initial_scale;
            let left = f64::from(pointer.0 - area.left) / area.scale_factor - attach_x;
            let top = f64::from(pointer.1 - area.top) / area.scale_factor - attach_y;
            let (x, y, width, height) = island_geometry(area, target.height, Some((left, top)));
            native::place_docked(window, x, y, width, height, false)?;
            position = Some(IslandPosition {
                monitor: monitor.name().cloned(),
                monitor_origin: (monitor.position().x, monitor.position().y),
                left: f64::from(x - area.left) / area.scale_factor,
                top: f64::from(y - area.top) / area.scale_factor,
            });
            Ok(())
        },
    );
    let dropped = matches!(&attempt, Ok(native::EdgeDrag::Dropped));
    let result = match attempt {
        Ok(native::EdgeDrag::Click) => return Ok(false),
        Ok(native::EdgeDrag::Dropped) => match position.as_ref() {
            Some(position) => core.store.save_preference(
                ISLAND_POSITION,
                &serde_json::to_string(position).map_err(err)?,
            ),
            None => Ok(()),
        },
        Ok(native::EdgeDrag::Cancelled) => Ok(()),
        Err(error) => Err(error),
    };
    if position.is_some() && (!dropped || result.is_err()) {
        let (x, y, width, height) = saved_island_geometry(app, target.height)?;
        native::place_docked(window, x, y, width, height, false)?;
    }
    result.map(|()| true)
}

fn island_reconcile(
    app: &AppHandle,
    target: Option<crate::reminder_engine::Target>,
) -> AppResult<()> {
    use crate::{reminder_engine::Surface, reminder_host::IslandWindow};
    let core = app.state::<Core>();
    let service = &core.reminders;
    let Some(target) = target else {
        let label = service
            .island_window
            .lock()
            .map_err(err)?
            .as_ref()
            .map(|view| view.label.clone());
        if let Some(label) = label {
            if let Some(w) = app.get_webview_window(&label) {
                native::hide(&w)?;
                app.emit_to(&label, "host:island-content", None::<serde_json::Value>)
                    .map_err(err)?;
            }
            if let Some(view) = service.island_window.lock().map_err(err)?.as_mut() {
                view.idle_since.get_or_insert_with(Instant::now);
            }
        }
        return release_idle_island(app);
    };
    if hidden(app)? {
        return Ok(());
    }
    let (label, window) = {
        let mut cached = service.island_window.lock().map_err(err)?;
        let existing = cached
            .as_ref()
            .and_then(|view| app.get_webview_window(&view.label));
        let label = existing
            .as_ref()
            .map(|window| window.label().to_owned())
            .unwrap_or_else(|| format!("island-host-{}", uuid::Uuid::new_v4()));
        *cached = Some(IslandWindow {
            label: label.clone(),
            idle_since: None,
        });
        (label, existing)
    };
    let active = || service.target(Surface::Notice).as_ref() == Some(&target);
    let result: AppResult<()> = (|| {
        let w = if let Some(w) = window {
            w
        } else {
            build(
                app,
                &label,
                "island.html".into(),
                f64::from(ISLAND_WIDTH),
                f64::from(target.height),
            )?
        };
        wait_ready_while(app, &label, &target.owner, Duration::ZERO, active)?;
        let mut snapshot = service.notice_snapshot(&target)?;
        let show_window = snapshot["hidden"] != true && snapshot["opacity"] != 0;
        snapshot["marketAudioMuted"] = serde_json::json!(
            core.integration.as_ref().is_some_and(|c| c.market_check())
                || crate::market_runtime::is_check(app)
        );
        app.emit_to(&label, "host:island-content", &snapshot)
            .map_err(err)?;
        wait_ready_while(app, &label, &target.event, Duration::ZERO, active)?;
        let (x, y, width, height) = saved_island_geometry(app, target.height)?;
        service.show_target(app, &target, &label, || {
            if w.outer_position().map_err(err)? != tauri::PhysicalPosition::new(x, y)
                || w.outer_size().map_err(err)? != tauri::PhysicalSize::new(width, height)
            {
                native::place_docked(&w, x, y, width, height, false)?;
            }
            let visible = w.is_visible().map_err(err)?;
            if show_window && !visible {
                native::show(&w)?;
            } else if !show_window && visible {
                native::hide(&w)?;
            }
            Ok(())
        })?;
        if show_window {
            crate::market_runtime::visible_evidence(app, &w, &target.event, &snapshot)?;
        }
        Ok(())
    })();
    {
        let key = format!("{label}/{}", target.event);
        let mut visibility = core.visibility.lock().map_err(err)?;
        visibility.ready.remove(&key);
        visibility.failed.remove(&key);
    }
    if let Err(error) = result {
        if error.starts_with("SESSION_EXPIRED:") {
            return Ok(());
        }
        if active() {
            service.failed(app, &target, error.clone());
        }
        service.island_window.lock().map_err(err)?.take();
        let _ = dispose(app, &label);
        return Err(error);
    }
    Ok(())
}

pub(crate) fn release_idle_island(app: &AppHandle) -> AppResult<()> {
    use crate::{reminder_engine::Surface, reminder_store::Channel};
    let core = app.state::<Core>();
    if core.reminders.target(Surface::Notice).is_some() {
        return Ok(());
    }
    let enabled = Channel::Island.enabled_in(&core.store)?;
    let mut cached = core.reminders.island_window.lock().map_err(err)?;
    if cached
        .as_ref()
        .is_some_and(|view| !enabled || view.expired(Instant::now()))
    {
        let label = cached.take().expect("已检查胶囊窗口").label;
        drop(cached);
        dispose(app, &label)?;
    }
    Ok(())
}
pub(crate) fn keyboard_close_all(app: &AppHandle) -> AppResult<()> {
    for label in app
        .webview_windows()
        .keys()
        .filter(|label| label.starts_with("keyboard-"))
        .cloned()
        .collect::<Vec<_>>()
    {
        dispose(app, &label)?;
    }
    Ok(())
}
pub(crate) fn keyboard_create(app: &AppHandle, id: &str, generation: u64) -> AppResult<()> {
    let core = app.state::<Core>();
    if core.quitting.load(std::sync::atomic::Ordering::Acquire)
        || hidden(app)?
        || !core.keyboard.current(id, generation)
    {
        return Ok(());
    }
    let label = format!("keyboard-{id}");
    let result = (|| {
        let w = build(
            app,
            &label,
            format!("index.html?keyboardOverlay={id}"),
            450.,
            240.,
        )?;
        w.set_ignore_cursor_events(true).map_err(err)?;
        w.set_focusable(false).map_err(err)?;
        wait_ready(app, &label, id)?;
        if !core.keyboard.current(id, generation) || hidden(app)? {
            dispose(app, &label)?;
        }
        Ok(())
    })();
    if result.is_err() {
        let _ = dispose(app, &label);
    }
    result
}
pub(crate) fn keyboard_visibility(app: &AppHandle, id: &str, generation: u64) -> AppResult<()> {
    let core = app.state::<Core>();
    if !core.keyboard.current(id, generation) {
        return Ok(());
    }
    let w = app
        .get_webview_window(&format!("keyboard-{id}"))
        .ok_or("键盘演示叠加层不存在")?;
    if core.quitting.load(std::sync::atomic::Ordering::Acquire)
        || hidden(app)?
        || !core.keyboard.wants_show(id, generation)
    {
        return native::hide(&w);
    }
    let area = area(app, false)?;
    let size = w.outer_size().map_err(err)?;
    w.set_position(tauri::PhysicalPosition::new(
        area.left + (area.width as i32 - size.width as i32) / 2,
        area.top + area.height as i32 - size.height as i32,
    ))
    .map_err(err)?;
    w.set_always_on_top(true).map_err(err)?;
    w.set_ignore_cursor_events(true).map_err(err)?;
    if core.keyboard.wants_show(id, generation) && !hidden(app)? {
        native::show(&w)?;
    }
    Ok(())
}
pub fn ready(app: &AppHandle, label: &str, id: &str) -> AppResult<()> {
    app.state::<Core>()
        .visibility
        .lock()
        .map_err(err)?
        .ready
        .insert(format!("{label}/{id}"), std::time::Instant::now());
    Ok(())
}
pub(crate) fn market_painted(app: &AppHandle, label: &str, id: &str) -> AppResult<()> {
    let core = app.state::<Core>();
    let mut state = core.visibility.lock().map_err(err)?;
    let key = format!("{label}/{id}");
    state.market_previews.remove(&key);
    state.market_frames.insert(key, Instant::now());
    Ok(())
}

fn handoff_market_frames(
    app: &AppHandle,
    label: &str,
    started: Instant,
    previews: impl IntoIterator<Item = (String, crate::market_frame::Preview)>,
) -> AppResult<()> {
    let core = app.state::<Core>();
    let mut state = core.visibility.lock().map_err(err)?;
    let mut pending = Vec::new();
    for (id, preview) in previews {
        let key = format!("{label}/{id}");
        if !state
            .market_frames
            .get(&key)
            .is_some_and(|painted| *painted >= started)
            && !state.failed.contains_key(&key)
        {
            pending.push(key.clone());
            state.market_previews.insert(key, (started, preview));
        }
    }
    drop(state);
    if !pending.is_empty() {
        let lifetime = if label.starts_with("detail-") {
            Duration::from_secs(4)
        } else {
            Duration::from_millis(1400)
        };
        let app = app.clone();
        tauri::async_runtime::spawn(async move {
            tokio::time::sleep(lifetime).await;
            let core = app.state::<Core>();
            let Ok(mut state) = core.visibility.lock() else {
                return;
            };
            for key in pending {
                if state
                    .market_previews
                    .get(&key)
                    .is_some_and(|(opened, _)| *opened == started)
                {
                    state.market_previews.remove(&key);
                }
            }
        });
    }
    Ok(())
}
pub fn failed(app: &AppHandle, label: &str, id: &str, error: String) -> AppResult<()> {
    let core = app.state::<Core>();
    let mut state = core.visibility.lock().map_err(err)?;
    let key = format!("{label}/{id}");
    state.market_previews.remove(&key);
    state.failed.insert(key, error);
    Ok(())
}
fn wait_ready(app: &AppHandle, label: &str, id: &str) -> AppResult<()> {
    wait_ready_while(app, label, id, Duration::from_millis(800), || true)
}
fn wait_ready_while(
    app: &AppHandle,
    label: &str,
    id: &str,
    observe: Duration,
    active: impl Fn() -> bool,
) -> AppResult<()> {
    let key = format!("{label}/{id}");
    let deadline = std::time::Instant::now() + Duration::from_secs(12);
    loop {
        if !active() {
            return Err("SESSION_EXPIRED: 显示任务已被替换".into());
        }
        {
            let core = app.state::<Core>();
            let v = core.visibility.lock().map_err(err)?;
            if let Some(e) = v.failed.get(&key) {
                return Err(format!("LOAD_FAILED: {e}"));
            }
            if v.ready.get(&key).is_some_and(|t| t.elapsed() >= observe) {
                return Ok(());
            }
        }
        if app.get_webview_window(label).is_none() {
            return Err("LOAD_FAILED: 目标窗口已关闭".into());
        }
        if std::time::Instant::now() >= deadline {
            return Err("LOAD_FAILED: 目标组件握手超时".into());
        }
        std::thread::sleep(Duration::from_millis(if observe.is_zero() {
            8
        } else {
            30
        }));
    }
}
fn wait_panel_shell(app: &AppHandle) -> AppResult<(Duration, Option<Instant>)> {
    let core = app.state::<Core>();
    let started = Instant::now();
    while started.elapsed() < Duration::from_secs(3) {
        let ready = core
            .visibility
            .lock()
            .map_err(err)?
            .panel_view
            .as_ref()
            .and_then(|view| view.ready_at);
        if ready.is_some() {
            return Ok((started.elapsed(), ready));
        }
        if app.get_webview_window("panel").is_none() {
            return Err("面板已关闭".into());
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    // 宿主页未及时报告时仍显示窗口，保留加载状态和收起入口。
    Ok((started.elapsed(), None))
}
pub(crate) fn area(
    app: &AppHandle,
    at_pointer: bool,
) -> AppResult<crate::desktop_geometry::WorkArea> {
    let monitor = if at_pointer {
        let p = app.cursor_position().map_err(err)?;
        app.monitor_from_point(p.x, p.y).map_err(err)?
    } else {
        open_panel_window(app).and_then(|w| w.current_monitor().ok().flatten())
    };
    monitor_area(app, monitor)
}
fn monitor_area(app: &AppHandle, monitor: Option<tauri::Monitor>) -> AppResult<WorkArea> {
    let m = monitor
        .or(app.primary_monitor().map_err(err)?)
        .ok_or("未找到可用显示器")?;
    Ok(work_area(&m))
}
fn work_area(m: &tauri::Monitor) -> WorkArea {
    let a = m.work_area();
    WorkArea {
        left: a.position.x,
        top: a.position.y,
        width: a.size.width,
        height: a.size.height,
        scale_factor: m.scale_factor(),
    }
}
fn dock_monitor(app: &AppHandle, settings: &Preferences) -> AppResult<tauri::Monitor> {
    if let Some(name) = &settings.edge_monitor {
        if let Some(monitor) = app
            .available_monitors()
            .map_err(err)?
            .into_iter()
            .find(|m| m.name() == Some(name))
        {
            return Ok(monitor);
        }
    }
    app.primary_monitor()
        .map_err(err)?
        .ok_or_else(|| "未找到可用显示器".into())
}
fn panel_area(app: &AppHandle) -> AppResult<WorkArea> {
    Ok(work_area(&dock_monitor(app, &read_panel_settings(app)?)?))
}
pub(crate) fn read_panel_settings(app: &AppHandle) -> AppResult<Preferences> {
    let raw = app.state::<Core>().store.preference("panel");
    let value = raw
        .map(|s| serde_json::from_str::<Preferences>(&s).map_err(err))
        .transpose()?
        .unwrap_or_default();
    value.validate()?;
    Ok(value)
}
pub fn panel_preferences(app: &AppHandle) -> AppResult<serde_json::Value> {
    serde_json::to_value(read_panel_settings(app)?).map_err(err)
}
pub(crate) fn panel_metrics(
    app: &AppHandle,
    settings: &Preferences,
) -> AppResult<serde_json::Value> {
    if let Some(w) = open_panel_window(app) {
        let area = work_area(&dock_monitor(app, settings)?);
        let r = native::describe(&w);
        return Ok(
            serde_json::json!({"effective_ratio":r["rect"]["width"].as_f64().unwrap_or(0.)/area.width as f64,"rect":r["rect"]}),
        );
    }
    Ok(serde_json::Value::Null)
}
pub fn save_panel(app: &AppHandle, ratio: f64, tint: f64) -> AppResult<()> {
    let mut settings = read_panel_settings(app)?;
    settings.ratio = ratio;
    settings.tint = tint;
    save_panel_settings(app, settings)
}
pub fn save_panel_settings(app: &AppHandle, settings: Preferences) -> AppResult<()> {
    settings.validate()?;
    let previous = read_panel_settings(app)?;
    let edge_changed = previous.edge != settings.edge
        || previous.edge_style != settings.edge_style
        || previous.edge_monitor != settings.edge_monitor;
    let layout = |settings: &Preferences| -> AppResult<()> {
        if edge_changed || previous.ratio != settings.ratio {
            layout_panel(app)?;
        }
        if edge_changed {
            sync_edge(app, settings)?;
        }
        Ok(())
    };
    app.state::<Core>()
        .store
        .save_preference("panel", &serde_json::to_string(&settings).map_err(err)?)?;
    if let Err(e) = layout(&settings) {
        app.state::<Core>()
            .store
            .save_preference("panel", &serde_json::to_string(&previous).map_err(err)?)?;
        if let Err(restore) = layout_panel(app).and_then(|_| sync_edge(app, &previous)) {
            return Err(format!("{e}；恢复面板几何失败：{restore}"));
        }
        return Err(e);
    }
    #[cfg(windows)]
    if app.state::<Core>().integration.is_none() && app.state::<Core>().verification.is_none() {
        crate::desktop_input::set_enabled(settings.desktop_double_click);
    }
    changed(app)
}

pub fn change_panel_groups(app: &AppHandle, change: crate::panel::GroupChange) -> AppResult<()> {
    let core = app.state::<Core>();
    let before = core.store.panel_groups()?;
    let area = match &change {
        crate::panel::GroupChange::Move { instance, group }
            if before.membership.get(instance) != group.as_ref() =>
        {
            Some(panel_placement_area(app)?)
        }
        _ => None,
    };
    let after = core.store.change_panel_groups(change, area)?;
    core.visibility
        .lock()
        .map_err(err)?
        .panel_scroll
        .retain(|group, _| {
            group
                .as_ref()
                .is_none_or(|id| after.groups.iter().any(|group| &group.id == id))
        });
    for instance in instances(app)? {
        if let Some(id) = instance["id"].as_str() {
            if before.contains(id) != after.contains(id) {
                release_surface(app, "panel", Some(id))?;
            }
        }
    }
    changed(app)?;
    layout_panel(app)
}

fn panel_placement_area(app: &AppHandle) -> AppResult<crate::panel::PlacementArea> {
    let settings = read_panel_settings(app)?;
    Ok(crate::panel::PlacementArea {
        work_area: work_area(&dock_monitor(app, &settings)?),
        ratio: settings.ratio,
    })
}

struct PanelLayoutView {
    data: serde_json::Value,
    groups: crate::panel::Groups,
}

impl PanelLayoutView {
    fn read(app: &AppHandle) -> AppResult<Self> {
        let data = app.state::<Core>().store.presentation_snapshot(None)?;
        let groups = serde_json::from_value(data["panelGroups"].clone()).map_err(err)?;
        Ok(Self { data, groups })
    }

    fn min_width(&self) -> AppResult<f64> {
        let packages = self.data["packages"].as_array().ok_or("组件包列表无效")?;
        let instances = self.data["instances"].as_array().ok_or("实例列表无效")?;
        let mut minimum = 0f64;
        for instance in instances.iter().filter(|item| {
            item["visible"] == true
                && item["id"]
                    .as_str()
                    .is_some_and(|id| self.groups.contains(id))
        }) {
            let width = packages
                .iter()
                .find(|package| package["id"] == instance["packageId"])
                .and_then(|package| package["minSize"]["width"].as_f64())
                .ok_or("组件最小宽度无效")?;
            minimum = minimum.max(width);
        }
        Ok(crate::panel::minimum_panel_width(minimum))
    }
}

fn panel_min_width(app: &AppHandle) -> AppResult<f64> {
    PanelLayoutView::read(app)?.min_width()
}

pub fn resize_panel_width(app: &AppHandle) -> AppResult<()> {
    if hidden(app)? {
        return Err("请先恢复组件显示".into());
    }
    let window = open_panel_window(app).ok_or("面板已关闭")?;
    app.state::<Core>()
        .visibility
        .lock()
        .map_err(err)?
        .clear_panel_previews();
    let area = panel_area(app)?;
    let minimum = panel_min_width(app)?;
    let result = (|| {
        let mut settings = read_panel_settings(app)?;
        if let Some(geometry) =
            native::resize_panel_width(&window, area, minimum, settings.edge.side)?
        {
            settings.ratio = geometry.effective_ratio;
            save_panel_settings(app, settings)
        } else {
            layout_panel(app)
        }
    })();
    if let Err(error) = result {
        if let Err(restore) = layout_panel(app) {
            return Err(format!("{error}；恢复原面板宽度失败：{restore}"));
        }
        return Err(error);
    }
    Ok(())
}

fn layout_panel(app: &AppHandle) -> AppResult<()> {
    if let Some(w) = open_panel_window(app) {
        app.state::<Core>()
            .visibility
            .lock()
            .map_err(err)?
            .clear_panel_previews();
        let a = panel_area(app)?;
        place_panel(app, &w, panel_geometry(app, a)?)?;
    }
    Ok(())
}
fn panel_geometry(
    app: &AppHandle,
    area: crate::desktop_geometry::WorkArea,
) -> AppResult<crate::desktop_geometry::PanelGeometry> {
    let settings = read_panel_settings(app)?;
    fit_panel_geometry(area, &settings, panel_min_width(app)?)
}

fn fit_panel_geometry(
    area: WorkArea,
    settings: &Preferences,
    minimum: f64,
) -> AppResult<crate::desktop_geometry::PanelGeometry> {
    let mut geometry = crate::desktop_geometry::panel_geometry(area, settings.ratio, minimum)?;
    geometry.left = settings.edge.side.window_left(area, geometry.width);
    Ok(geometry)
}
fn place_panel(
    app: &AppHandle,
    window: &WebviewWindow,
    geometry: crate::desktop_geometry::PanelGeometry,
) -> AppResult<()> {
    native::place_docked(
        window,
        geometry.left,
        geometry.top,
        geometry.width,
        geometry.height,
        false,
    )?;
    app.emit_to("panel", "host:panel-geometry", geometry)
        .map_err(err)
}
pub fn dimensions(app: &AppHandle, id: &str) -> AppResult<(f64, f64, f64, f64)> {
    let snapshot = app.state::<Core>().store.presentation_snapshot(Some(id))?;
    let i = snapshot["instances"]
        .as_array()
        .and_then(|items| items.first())
        .ok_or("实例不存在")?;
    let p = snapshot["packages"]
        .as_array()
        .and_then(|packages| packages.first())
        .ok_or("组件包不存在")?;
    let n = |v: &serde_json::Value| v.as_f64().ok_or("组件尺寸无效");
    Ok((
        n(i.get("width")
            .filter(|v| !v.is_null())
            .unwrap_or(&p["defaultSize"]["width"]))?,
        n(i.get("height")
            .filter(|v| !v.is_null())
            .unwrap_or(&p["defaultSize"]["height"]))?,
        n(&p["minSize"]["width"])?,
        n(&p["minSize"]["height"])?,
    ))
}
struct DesktopPlacement {
    x: i32,
    y: i32,
    width: u32,
    height: u32,
    scale: f64,
}

impl DesktopPlacement {
    fn rect(&self) -> windows_sys::Win32::Foundation::RECT {
        windows_sys::Win32::Foundation::RECT {
            left: self.x,
            top: self.y,
            right: self.x + self.width as i32,
            bottom: self.y + self.height as i32,
        }
    }
}

fn windows_overlap(
    a: windows_sys::Win32::Foundation::RECT,
    b: windows_sys::Win32::Foundation::RECT,
) -> bool {
    a.left < b.right && b.left < a.right && a.top < b.bottom && b.top < a.bottom
}

fn desktop_placement(
    app: &AppHandle,
    id: &str,
    saved: Option<&serde_json::Value>,
) -> AppResult<DesktopPlacement> {
    let (width, height, _, _) = dimensions(app, id)?;
    let a = area(app, false)?;
    let (x, y, width, height) = if let Some(g) = saved {
        let old_scale = g["scale"]
            .as_f64()
            .filter(|s| s.is_finite() && *s > 0.)
            .ok_or("保存缩放无效")?;
        let x = g["x"].as_f64().ok_or("保存位置无效")? * old_scale;
        let y = g["y"].as_f64().ok_or("保存位置无效")? * old_scale;
        let m = app
            .monitor_from_point(x, y)
            .map_err(err)?
            .or(app.primary_monitor().map_err(err)?)
            .ok_or("未找到显示器")?;
        let wa = m.work_area();
        let w = (g["width"].as_f64().unwrap_or(width) * m.scale_factor())
            .round()
            .min(wa.size.width as f64)
            .max(120.);
        let h = (g["height"].as_f64().unwrap_or(height) * m.scale_factor())
            .round()
            .min(wa.size.height as f64)
            .max(80.);
        (
            x.clamp(
                wa.position.x as f64,
                (wa.position.x as f64 + wa.size.width as f64 - w).max(wa.position.x as f64),
            ),
            y.clamp(
                wa.position.y as f64,
                (wa.position.y as f64 + wa.size.height as f64 - h).max(wa.position.y as f64),
            ),
            w,
            h,
        )
    } else {
        let width = (width * a.scale_factor).min(a.width as f64).round() as u32;
        let height = (height * a.scale_factor).min(a.height as f64).round() as u32;
        let occupied = app
            .webview_windows()
            .values()
            .filter(|w| w.label().starts_with("float-"))
            .map(|w| {
                let r = native::describe(w);
                let r = &r["rect"];
                (
                    r["left"].as_i64().unwrap_or(0) as i32,
                    r["top"].as_i64().unwrap_or(0) as i32,
                    r["width"].as_u64().unwrap_or(0) as u32,
                    r["height"].as_u64().unwrap_or(0) as u32,
                )
            })
            .collect::<Vec<_>>();
        let (x, y) = crate::desktop_geometry::initial_position(a, width, height, &occupied);
        (x as f64, y as f64, width as f64, height as f64)
    };
    Ok(DesktopPlacement {
        x: x as i32,
        y: y as i32,
        width: width as u32,
        height: height as u32,
        scale: a.scale_factor,
    })
}

struct DesktopMarketPreview {
    placement: DesktopPlacement,
    started: Instant,
    preview: crate::market_frame::Preview,
}

fn show_desktop_instance(app: &AppHandle, id: &str, state: &serde_json::Value) -> AppResult<()> {
    let label = format!("float-{id}");
    let w = match app.get_webview_window(&label) {
        Some(w) => w,
        None => create_desktop_window(app, id, &label, state, None)?,
    };
    finish_desktop_instance(app, id, &w)
}

fn finish_desktop_instance(app: &AppHandle, id: &str, w: &WebviewWindow) -> AppResult<()> {
    if let Err(e) = wait_ready(app, w.label(), id) {
        let _ = dispose(app, w.label());
        return Err(e);
    }
    native::show(w)
}

fn create_desktop_window(
    app: &AppHandle,
    id: &str,
    label: &str,
    state: &serde_json::Value,
    prepared: Option<DesktopMarketPreview>,
) -> AppResult<WebviewWindow> {
    let pinned = state["pinned"] == true;
    let (placement, started, preview) = if let Some(prepared) = prepared {
        (prepared.placement, prepared.started, Some(prepared.preview))
    } else {
        let core = app.state::<Core>();
        let saved = core.store.window_layout(label)?;
        let placement = desktop_placement(app, id, saved.as_ref())?;
        let started = Instant::now();
        let preview = if market_frame_enabled(app)
            && state["packageId"] == crate::alert_notice::MARKET_PACKAGE
        {
            crate::market_frame::Preview::start(app, label, id, placement.rect(), !pinned)
        } else {
            None
        };
        (placement, started, preview)
    };
    let DesktopPlacement {
        x,
        y,
        width,
        height,
        scale,
    } = placement;
    let w = build(
        app,
        label,
        format!("surface.html?instance={id}"),
        f64::from(width) / scale,
        f64::from(height) / scale,
    )?;
    // 附着前先设定物理尺寸；attach 沿用已经验证的无焦点显示路径。
    let attached = native::place(&w, x, y, width, height, false)
        .and_then(|_| native::attach(&w, x, y))
        .and_then(|_| {
            if pinned {
                native::toggle_pin(&w)?;
            }
            Ok(())
        });
    if let Err(e) = attached {
        let _ = dispose(app, label);
        return Err(e);
    }
    if let Some(preview) = preview {
        preview.raise();
        handoff_market_frames(app, label, started, [(id.to_owned(), preview)])?;
    }
    Ok(w)
}
pub fn show_instance(app: &AppHandle, id: &str) -> AppResult<()> {
    if hidden(app)? {
        return Err("请先恢复组件显示".into());
    }
    let i = instance(app, id)?;
    if i["location"] == "panel" {
        let core = app.state::<Core>();
        if open_panel_window(app).is_none() || !core.store.panel_groups()?.contains(id) {
            // 面板收起或目标不在当前组时，首次显示由面板视口负责。
            return changed(app);
        }
        // 当前组已经打开时原位加载目标，保留面板的分组及窗口层级。
        core.visibility.lock().map_err(err)?.panel_target = Some(id.into());
        let result = changed(app).and_then(|_| wait_ready(app, "panel", id));
        core.visibility.lock().map_err(err)?.panel_target = None;
        result?;
    } else {
        show_desktop_instance(app, id, &i)?;
    }
    Ok(())
}

pub(crate) fn open_notification_source(app: &AppHandle, id: &str) -> AppResult<()> {
    let source = instance(app, id)?;
    let was_hidden = source["visible"] != true;
    if was_hidden {
        restore_instance(app, id)?;
    }
    if source["location"] == "panel" {
        let groups = app.state::<Core>().store.panel_groups()?;
        let group = groups.membership.get(id).cloned();
        if group != groups.active {
            change_panel_groups(app, crate::panel::GroupChange::Select { group })?;
        }
        show_panel(app, true)?;
        show_instance(app, id)?;
        app.emit_to("panel", "host:reveal-instance", id)
            .map_err(err)
    } else if was_hidden {
        Ok(())
    } else {
        show_instance(app, id)
    }
}
fn edge_handle(app: &AppHandle) -> Option<usize> {
    desktop_edge::handle().or_else(|| {
        app.get_webview_window("edge")
            .and_then(|w| native::handle(&w).ok())
    })
}

pub fn show_panel_on_hover(app: &AppHandle) -> AppResult<bool> {
    let Some(edge) = edge_handle(app) else {
        return Ok(false);
    };
    if hidden(app)? || scene_is_foreground(panel_scene()) || !edge_visible(edge) {
        return Ok(false);
    }
    let blocked = app
        .state::<Core>()
        .visibility
        .lock()
        .map_err(err)?
        .edge_hover_block
        .is_some();
    if blocked || open_panel_window(app).is_some() || !native::hover_hits(edge as _)? {
        return Ok(false);
    }
    show_panel(app, false)?;
    Ok(true)
}

fn set_panel_layer(window: &WebviewWindow, foreground: bool, focus: bool) -> AppResult<()> {
    if let Err(error) = native::set_panel_layer(window, foreground, focus) {
        return match native::set_panel_layer(window, !foreground, false) {
            Ok(()) => Err(error),
            Err(restore) => Err(format!("{error}；恢复面板层级失败：{restore}")),
        };
    }
    set_panel_foreground(foreground);
    Ok(())
}

fn market_frame_enabled(app: &AppHandle) -> bool {
    let core = app.state::<Core>();
    core.verification.is_none()
        && core
            .integration
            .as_ref()
            .is_none_or(|config| config.market_native_frame() || !config.standalone_check())
}

fn panel_market_targets(
    app: &AppHandle,
    layout_view: &PanelLayoutView,
    area: WorkArea,
    geometry: crate::desktop_geometry::PanelGeometry,
) -> AppResult<Vec<(String, windows_sys::Win32::Foundation::RECT)>> {
    use windows_sys::Win32::Foundation::RECT;
    let core = app.state::<Core>();
    let snapshot = &layout_view.data;
    let groups = &layout_view.groups;
    let scroll = core
        .visibility
        .lock()
        .map_err(err)?
        .panel_scroll
        .get(&groups.active)
        .copied()
        .unwrap_or_default();
    let layouts = &snapshot["panelLayouts"];
    let dpi = area.scale_factor;
    let viewport_width = f64::from(geometry.width) / dpi;
    let viewport_height = f64::from(geometry.height) / dpi;
    let available = (viewport_width - 24.).max(0.);
    let packages = snapshot["packages"].as_array().ok_or("组件包列表无效")?;
    let instances = snapshot["instances"].as_array().ok_or("实例列表无效")?;
    let mut next_y = 0f64;
    let mut visible = Vec::new();
    for item in instances {
        let Some(id) = item["id"].as_str() else {
            continue;
        };
        if item["visible"] != true || item["location"] != "panel" || !groups.contains(id) {
            continue;
        }
        let Some(package) = packages.iter().find(|p| p["id"] == item["packageId"]) else {
            continue;
        };
        let min = serde_json::from_value::<crate::widgets::Size>(package["minSize"].clone())
            .map_err(err)?;
        let layout = layouts
            .get(id)
            .and_then(|value| serde_json::from_value::<crate::panel::Layout>(value.clone()).ok())
            .unwrap_or_else(|| crate::panel::Layout {
                x: 0.,
                y: next_y,
                width: item["width"]
                    .as_f64()
                    .or_else(|| package["defaultSize"]["width"].as_f64())
                    .unwrap_or(f64::from(min.width)),
                height: item["height"]
                    .as_f64()
                    .or_else(|| package["defaultSize"]["height"].as_f64())
                    .unwrap_or(f64::from(min.height)),
            })
            .fitted(available, &min);
        next_y = next_y.max(layout.y + layout.height + 12.);
        let x = 12. + layout.x - scroll.left;
        let y = 56. + layout.y - scroll.top;
        let (l, t, r, b) = (
            x.max(0.),
            y.max(44.),
            (x + layout.width).min(viewport_width),
            (y + layout.height).min(viewport_height),
        );
        if r <= l || b <= t {
            continue;
        }
        visible.push((
            id.to_owned(),
            item["packageId"] == "local.souldesk.market"
                && x == l
                && y == t
                && r - l >= 220.
                && b - t >= 122.,
            RECT {
                left: geometry.left + (l * dpi).round() as i32,
                top: geometry.top + (t * dpi).round() as i32,
                right: geometry.left + (r * dpi).round() as i32,
                bottom: geometry.top + (b * dpi).round() as i32,
            },
        ));
    }
    // 预览子窗位于 WebView 上方，跳过被后排组件覆盖的卡片，保留面板原有层级。
    let mut targets = Vec::new();
    for (index, (id, eligible, rect)) in visible.iter().enumerate() {
        if *eligible
            && !visible[index + 1..]
                .iter()
                .any(|(_, _, other)| windows_overlap(*rect, *other))
        {
            targets.push((id.clone(), *rect));
        }
    }
    targets.sort_by_key(|(_, rect)| (rect.top, rect.left));
    Ok(targets)
}

pub fn show_panel(app: &AppHandle, focus: bool) -> AppResult<()> {
    show_panel_with_chart_priority(app, focus, true)
}

pub(crate) fn show_panel_with_chart_priority(
    app: &AppHandle,
    focus: bool,
    prioritize_chart: bool,
) -> AppResult<()> {
    if hidden(app)? {
        return Ok(());
    }
    let started = Instant::now();
    let parked = panel_parked(app);
    let created = app.get_webview_window("panel").is_none();
    let settings = read_panel_settings(app)?;
    let area = work_area(&dock_monitor(app, &settings)?);
    let layout = PanelLayoutView::read(app)?;
    let geometry = fit_panel_geometry(area, &settings, layout.min_width()?)?;
    let view_id = created.then(|| uuid::Uuid::new_v4().to_string());
    {
        let core = app.state::<Core>();
        let mut v = core.visibility.lock().map_err(err)?;
        if let Some(id) = &view_id {
            v.panel_view = Some(PanelView {
                id: id.clone(),
                ready_at: None,
                accepts_chart_click: prioritize_chart,
                chart_click: None,
            });
        }
    }
    let mut previews = if created && market_frame_enabled(app) {
        match panel_market_targets(app, &layout, area, geometry) {
            Ok(targets) => crate::market_frame::Preview::start_many(
                app,
                targets
                    .into_iter()
                    .map(|(instance, rect)| crate::market_frame::WatchTarget {
                        label: "panel".into(),
                        instance,
                        rect,
                        desktop_child: false,
                    })
                    .collect(),
            ),
            Err(reason) => {
                let core = app.state::<Core>();
                if core
                    .integration
                    .as_ref()
                    .is_some_and(crate::integration::Config::market_native_frame)
                {
                    let _ = core.store.log(
                        "market-frame",
                        &format!(
                            "panel: {reason}; {}×{} @{}",
                            geometry.width, geometry.height, area.scale_factor
                        ),
                    );
                }
                Vec::new()
            }
        }
    } else {
        Vec::new()
    };
    let creating = Instant::now();
    let w = if let Some(id) = view_id.as_deref() {
        build(
            app,
            "panel",
            format!("surface.html?panel=1&view={id}"),
            f64::from(geometry.width) / area.scale_factor,
            f64::from(geometry.height) / area.scale_factor,
        )?
    } else {
        app.get_webview_window("panel").ok_or("面板已关闭")?
    };
    let webview_ready = Instant::now();
    let webview = webview_ready.duration_since(creating);
    if parked {
        set_panel_memory_target(app, &w, false);
    }
    place_panel(app, &w, geometry)?;
    let pointer_started_inside = native::pointer_inside(&w).unwrap_or(false);
    let entering_foreground = created || !scene_is_foreground(panel_scene());
    let shell = if created {
        wait_panel_shell(app)?
    } else {
        (Duration::ZERO, None)
    };
    if !previews.is_empty() {
        let panel = native::handle(&w)?;
        previews.retain(|(_, preview)| preview.attach_panel(panel));
        handoff_market_frames(app, "panel", started, previews)?;
    }
    let mut slide = None;
    if created || parked {
        let slide_started = Instant::now();
        match native::slide_panel(
            &w,
            true,
            settings.slide_in_ms,
            settings.edge.side,
            panel_slide_options(app, true),
        ) {
            Ok(timing) => slide = Some((slide_started.elapsed(), timing)),
            Err(e) => app.state::<Core>().report(e),
        }
        native::maintain_panel_layer(&w, true, focus)?;
        set_panel_foreground(true);
        if parked {
            let core = app.state::<Core>();
            core.visibility.lock().map_err(err)?.panel_parked = false;
        }
    } else if !scene_is_foreground(panel_scene()) {
        set_panel_layer(&w, true, focus)?;
    } else {
        native::maintain_panel_layer(&w, true, focus)?;
        native::show(&w)?;
    }
    // 滑入时收到的走势图点击优先打开详情，侧栏不再抢回焦点。
    let chart_click = if let Some(id) = view_id.as_deref() {
        let core = app.state::<Core>();
        let mut state = core.visibility.lock().map_err(err)?;
        state
            .panel_view
            .as_mut()
            .filter(|view| view.id == id)
            .and_then(|view| {
                view.accepts_chart_click = false;
                view.chart_click.take()
            })
    } else {
        None
    };
    let detail_opened = if let Some(click) = chart_click {
        match open_market_preview_chart(app, "panel", view_id.as_deref(), click) {
            Ok(opened) => opened,
            Err(error) => {
                app.state::<Core>().report(error);
                false
            }
        }
    } else {
        false
    };
    if focus && !detail_opened {
        w.set_focus().map_err(err)?;
    }
    if let Some(edge) = app.get_webview_window("edge") {
        native::hide(&edge)?;
    }
    desktop_edge::hide(app, false)?;
    if entering_foreground && !panel_locked(app)? {
        watch_panel_dismissal(&w, pointer_started_inside)?;
    }
    crate::integration::observe_panel_open(
        app,
        created,
        parked,
        webview,
        webview_ready,
        shell,
        started.elapsed(),
        detail_opened,
        slide,
    );
    changed(app)
}

fn panel_slide_options(app: &AppHandle, opening: bool) -> native::PanelSlideOptions {
    use crate::integration::Config;
    let core = app.state::<Core>();
    let config = core.integration.as_ref();
    native::PanelSlideOptions {
        legacy_frames: config.is_some_and(Config::market_panel_legacy_slide),
        force_clip: config.is_some_and(Config::market_panel_force_slide_clip),
        geometry_baseline: config.is_some_and(Config::market_panel_slide_geometry_baseline),
        trace: opening && config.is_some_and(Config::market_native_frame),
    }
}

pub fn collapse(app: &AppHandle) -> AppResult<()> {
    let Some(w) = open_panel_window(app) else {
        return Ok(());
    };
    let settings = read_panel_settings(app)?;
    app.state::<Core>()
        .visibility
        .lock()
        .map_err(err)?
        .clear_panel_previews();
    if panel_locked(app)? {
        if !scene_is_foreground(panel_scene()) {
            return Ok(());
        }
        set_panel_layer(&w, false, false)?;
    } else {
        if let Err(e) = native::slide_panel(
            &w,
            false,
            settings.slide_out_ms,
            settings.edge.side,
            panel_slide_options(app, false),
        ) {
            app.state::<Core>().report(e);
        }
        set_panel_foreground(false);
        if retain_panel_shell(app)? {
            native::hide(&w)?;
            set_panel_memory_target(app, &w, true);
            let core = app.state::<Core>();
            {
                let mut state = core.visibility.lock().map_err(err)?;
                state.panel_parked = true;
                state.panel_cycle = state.panel_cycle.wrapping_add(1);
            }
            expire_panel_shell(app, panel_scene());
            release_surface_sessions(app, "panel", None, true)?;
        } else {
            dispose(app, "panel")?;
        }
    }
    if !hidden(app)? {
        let edge = show_edge(app, &settings)?;
        block_hover_until_exit(app, edge)?;
    }
    changed(app)
}

fn retain_panel_shell(app: &AppHandle) -> AppResult<bool> {
    let core = app.state::<Core>();
    let enabled = core.verification.is_none()
        && core.integration.as_ref().is_none_or(|config| {
            config.market_native_frame()
                || config.panel_reuse().unwrap_or(!config.standalone_check())
        });
    let retain_for_test = core
        .integration
        .as_ref()
        .is_some_and(|config| config.panel_reuse() == Some(true));
    let native_warm = enabled
        && !retain_for_test
        && market_frame_enabled(app)
        && (|| {
            let settings = read_panel_settings(app).ok()?;
            let area = work_area(&dock_monitor(app, &settings).ok()?);
            let layout = PanelLayoutView::read(app).ok()?;
            let geometry = fit_panel_geometry(area, &settings, layout.min_width().ok()?).ok()?;
            panel_market_targets(app, &layout, area, geometry).ok()
        })()
        .is_some_and(|targets| {
            targets
                .iter()
                .any(|(id, _)| crate::market_frame::Preview::available(app, id))
        });
    Ok(enabled
        && !native_warm
        && core
            .visibility
            .lock()
            .map_err(err)?
            .panel_view
            .as_ref()
            .is_some_and(|view| view.ready_at.is_some()))
}

fn set_panel_memory_target(app: &AppHandle, window: &WebviewWindow, hidden: bool) {
    use ::windows::core::Interface;
    use webview2_com::Microsoft::Web::WebView2::Win32::{
        ICoreWebView2_19, COREWEBVIEW2_MEMORY_USAGE_TARGET_LEVEL_LOW,
        COREWEBVIEW2_MEMORY_USAGE_TARGET_LEVEL_NORMAL,
    };
    if !app
        .state::<Core>()
        .integration
        .as_ref()
        .is_some_and(crate::integration::Config::market_panel_low_memory)
    {
        return;
    }
    // 低内存目标保留宿主页面执行，让关栏状态正常卸载组件。
    let level = if hidden {
        COREWEBVIEW2_MEMORY_USAGE_TARGET_LEVEL_LOW
    } else {
        COREWEBVIEW2_MEMORY_USAGE_TARGET_LEVEL_NORMAL
    };
    let handle = app.clone();
    if let Err(error) = window.with_webview(move |platform| {
        let result = unsafe {
            platform
                .controller()
                .CoreWebView2()
                .and_then(|view| view.cast::<ICoreWebView2_19>())
                .and_then(|view| view.SetMemoryUsageTargetLevel(level))
        };
        if let Err(error) = result {
            handle.state::<Core>().report(err(error));
        }
    }) {
        app.state::<Core>().report(err(error));
    }
}

fn expire_panel_shell(app: &AppHandle, scene: u64) {
    let handle = app.clone();
    tauri::async_runtime::spawn(async move {
        tokio::time::sleep(PANEL_RETAIN_TIME).await;
        dispatch(&handle, move |app| {
            if panel_scene() == scene && panel_parked(app) {
                dispose(app, "panel")?;
            }
            Ok(())
        });
    });
}
fn edge_visible(raw: usize) -> bool {
    native::owned_alive(raw)
        && unsafe { windows_sys::Win32::UI::WindowsAndMessaging::IsWindowVisible(raw as _) } != 0
}

fn block_hover_until_exit(app: &AppHandle, edge: usize) -> AppResult<()> {
    let block = native::pointer_inside_window(edge as _)?.then(std::time::Instant::now);
    app.state::<Core>()
        .visibility
        .lock()
        .map_err(err)?
        .edge_hover_block = block;
    if let Some(block) = block {
        let app = app.clone();
        tauri::async_runtime::spawn(async move {
            loop {
                let inside =
                    edge_visible(edge) && native::pointer_inside_window(edge as _).unwrap_or(false);
                let core = app.state::<Core>();
                if let Ok(mut state) = core.visibility.lock() {
                    if state.edge_hover_block != Some(block) {
                        break;
                    }
                    if !inside || state.hidden {
                        state.edge_hover_block = None;
                        break;
                    }
                } else {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(50)).await;
            }
        });
    }
    Ok(())
}
fn panel_locked(app: &AppHandle) -> AppResult<bool> {
    Ok(app
        .state::<Core>()
        .visibility
        .lock()
        .map_err(err)?
        .panel_locked)
}

fn save_panel_lock(app: &AppHandle, locked: bool) -> AppResult<()> {
    let core = app.state::<Core>();
    core.store
        .save_preference("panel_locked", if locked { "true" } else { "false" })?;
    core.visibility.lock().map_err(err)?.panel_locked = locked;
    Ok(())
}

pub fn set_panel_locked(app: &AppHandle, locked: bool) -> AppResult<()> {
    if panel_locked(app)? == locked {
        return Ok(());
    }
    let panel = open_panel_window(app);
    if !locked && panel.is_some() && !scene_is_foreground(panel_scene()) {
        show_panel(app, true)?;
    }
    save_panel_lock(app, locked)?;
    if let Some(panel) = panel {
        if scene_is_foreground(panel_scene()) {
            set_panel_foreground(true);
            if !locked {
                watch_panel_dismissal(&panel, false)?;
            }
        }
    }
    changed(app)
}
fn edge_browser_directory(app: &AppHandle) -> AppResult<std::path::PathBuf> {
    let core = app.state::<Core>();
    if core.integration.is_some() || core.verification.is_some() {
        return Ok(core.store.root.join("webview").join("edge-shell"));
    }
    app.path().app_local_data_dir().map_err(err)
}

fn native_edge_enabled(app: &AppHandle) -> bool {
    let core = app.state::<Core>();
    core.verification.is_none()
        && core
            .integration
            .as_ref()
            .is_none_or(|config| !config.standalone_check() || config.market_native_entry())
}

fn edge_visual(area: WorkArea, style: EdgeStyle, position: EdgePosition) -> desktop_edge::Visual {
    let (width, height) = edge_size(area, style);
    desktop_edge::Visual {
        x: position.side.window_left(area, width),
        y: position.top(area, height),
        width: width as i32,
        height: height as i32,
        style,
        side: position.side,
    }
}

fn show_edge(app: &AppHandle, settings: &Preferences) -> AppResult<usize> {
    let area = work_area(&dock_monitor(app, settings)?);
    if native_edge_enabled(app) && app.get_webview_window("edge").is_none() {
        match desktop_edge::place(
            app,
            edge_visual(area, settings.edge_style, settings.edge),
            true,
        ) {
            Ok(()) => return desktop_edge::handle().ok_or("原生挂件窗口未就绪".into()),
            Err(error) => {
                desktop_edge::hide(app, true)?;
                app.state::<Core>()
                    .log_error(&format!("恢复网页侧边入口：{error}"));
            }
        }
    }
    let edge = edge_window(app)?;
    place_edge(&edge, area, settings.edge_style, settings.edge)?;
    emit_edge(app, "edge", settings.edge_style, settings.edge)?;
    let raw = native::handle(&edge)?;
    native::sync_edge_layer(raw, true)?;
    Ok(raw)
}

pub fn edge_window(app: &AppHandle) -> AppResult<WebviewWindow> {
    if let Some(w) = app.get_webview_window("edge") {
        return Ok(w);
    }
    let settings = read_panel_settings(app)?;
    let style = serde_json::json!(settings.edge_style);
    let side = serde_json::json!(settings.edge.side);
    let url = format!(
        "surface.html?edge=1&style={}&side={}",
        style.as_str().unwrap(),
        side.as_str().unwrap()
    );
    let (width, height) = settings.edge_style.size();
    let w = WebviewWindowBuilder::new(app, "edge", WebviewUrl::App(url.into()))
        .title("SoulDesk · 侧边入口")
        .inner_size(width, height)
        .min_inner_size(1., 1.)
        .transparent(true)
        .background_color(tauri::window::Color(0, 0, 0, 0))
        .shadow(false)
        .decorations(false)
        .resizable(false)
        .skip_taskbar(true)
        .always_on_top(true)
        .visible(false)
        .focused(false)
        .data_directory(edge_browser_directory(app)?)
        .initialization_script(host_script(app))
        .build()
        .map_err(err)?;
    native::prepare(&w)?;
    place_edge(
        &w,
        work_area(&dock_monitor(app, &settings)?),
        settings.edge_style,
        settings.edge,
    )?;
    Ok(w)
}
fn position_edge(app: &AppHandle, w: &WebviewWindow) -> AppResult<()> {
    let settings = read_panel_settings(app)?;
    place_edge(
        w,
        work_area(&dock_monitor(app, &settings)?),
        settings.edge_style,
        settings.edge,
    )
}
fn edge_size(area: WorkArea, style: EdgeStyle) -> (u32, u32) {
    let (width, height) = style.size();
    let pixels = |logical: f64, limit: u32| {
        (logical * area.scale_factor)
            .round()
            .clamp(1., f64::from(limit.max(1))) as u32
    };
    (pixels(width, area.width), pixels(height, area.height))
}
fn place_edge(
    w: &WebviewWindow,
    area: WorkArea,
    style: EdgeStyle,
    position: EdgePosition,
) -> AppResult<()> {
    let (width, height) = edge_size(area, style);
    native::place_docked(
        w,
        position.side.window_left(area, width),
        position.top(area, height),
        width,
        height,
        false,
    )
}
fn emit_edge(
    app: &AppHandle,
    label: &str,
    style: EdgeStyle,
    position: EdgePosition,
) -> AppResult<()> {
    app.emit_to(
        label,
        "host:panel-edge",
        serde_json::json!({"style": style, "position": position}),
    )
    .map_err(err)
}
fn sync_edge(app: &AppHandle, settings: &Preferences) -> AppResult<()> {
    if desktop_edge::handle().is_some() {
        let area = work_area(&dock_monitor(app, settings)?);
        desktop_edge::place(
            app,
            edge_visual(area, settings.edge_style, settings.edge),
            false,
        )?;
    }
    if let Some(w) = app.get_webview_window("edge") {
        place_edge(
            &w,
            work_area(&dock_monitor(app, settings)?),
            settings.edge_style,
            settings.edge,
        )?;
        emit_edge(app, "edge", settings.edge_style, settings.edge)?;
    }
    if app.get_webview_window("panel").is_some() {
        emit_edge(app, "panel", settings.edge_style, settings.edge)?;
    }
    Ok(())
}

pub fn drag_panel_edge(
    app: &AppHandle,
    source: &WebviewWindow,
    press: native::EdgePress,
) -> AppResult<bool> {
    // 置底时独立挂件仍可拖动，已开始滑入时则由面板上的挂件接手。
    let panel = open_panel_window(app);
    let window = if source.label() == "edge" && !source.is_visible().map_err(err)? {
        panel.as_ref().unwrap_or(source)
    } else {
        source
    };
    drag_edge(
        app,
        native::handle(window)?,
        window.label() == "edge",
        press,
    )
}

pub(crate) fn native_edge_input(
    app: &AppHandle,
    edge: usize,
    scene: u64,
    press: Option<native::EdgePress>,
    hover: bool,
) -> AppResult<()> {
    if desktop_edge::handle() != Some(edge)
        || scene != panel_scene()
        || hidden(app)?
        || !edge_visible(edge)
        || scene_is_foreground(scene)
    {
        return Ok(());
    }
    let opened = if hover {
        show_panel_on_hover(app)?
    } else {
        if let Some(press) = press {
            if drag_edge(app, edge, true, press)? || !native::pointer_inside_window(edge as _)? {
                return Ok(());
            }
        }
        toggle(app)?;
        true
    };
    if opened {
        app.state::<Core>()
            .edge_hits
            .fetch_add(1, Ordering::Relaxed);
    }
    Ok(())
}

fn drag_edge(
    app: &AppHandle,
    handle: usize,
    from_edge: bool,
    press: native::EdgePress,
) -> AppResult<bool> {
    if hidden(app)? || !edge_visible(handle) {
        return Ok(false);
    }
    let panel = open_panel_window(app);
    let mut settings = read_panel_settings(app)?;
    let original = settings.edge;
    let origin = dock_monitor(app, &settings)?;
    let origin_area = work_area(&origin);
    let (_, origin_height) = edge_size(origin_area, settings.edge_style);
    let monitors = app.available_monitors().map_err(err)?;
    let geometry = if panel.is_some() {
        Some((settings.ratio, panel_min_width(app)?))
    } else {
        None
    };
    let mut current = original;
    let mut target = &origin;
    let attempt =
        native::drag_panel_edge(handle, press, origin_area.scale_factor, |start, pointer| {
            let next_monitor = monitors
                .iter()
                .find(|monitor| {
                    let p = monitor.position();
                    let size = monitor.size();
                    (0..i64::from(size.width)).contains(&(i64::from(pointer.0) - i64::from(p.x)))
                        && (0..i64::from(size.height))
                            .contains(&(i64::from(pointer.1) - i64::from(p.y)))
                })
                .unwrap_or(target);
            let monitor_changed = target.position() != next_monitor.position();
            let area = work_area(next_monitor);
            let (_, height) = edge_size(area, settings.edge_style);
            let grab_ratio = ((f64::from(start.1)
                - f64::from(original.top(origin_area, origin_height)))
                / f64::from(origin_height))
            .clamp(0., 1.);
            let next = original.dragged(area, height, pointer, grab_ratio);
            if monitor_changed || next != current {
                let move_panel = monitor_changed || current.side != next.side;
                target = next_monitor;
                current = next;
                if let (Some(panel), Some((ratio, minimum))) = (&panel, geometry) {
                    if move_panel {
                        let mut geometry =
                            crate::desktop_geometry::panel_geometry(area, ratio, minimum)?;
                        geometry.left = next.side.window_left(area, geometry.width);
                        place_panel(app, panel, geometry)?;
                    }
                    emit_edge(app, "panel", settings.edge_style, next)?;
                }
                if from_edge {
                    if desktop_edge::handle() == Some(handle) {
                        desktop_edge::place(
                            app,
                            edge_visual(area, settings.edge_style, next),
                            false,
                        )?;
                    } else if let Some(web) = app.get_webview_window("edge") {
                        place_edge(&web, area, settings.edge_style, next)?;
                        emit_edge(app, "edge", settings.edge_style, next)?;
                    }
                }
            }
            Ok(())
        });
    let committed = matches!(&attempt, Ok(native::EdgeDrag::Dropped));
    let result = match attempt {
        Ok(native::EdgeDrag::Dropped)
            if current != original || target.position() != origin.position() =>
        {
            settings.edge = current;
            settings.edge_monitor = target.name().cloned();
            save_panel_settings(app, settings).map(|()| true)
        }
        other => other.map(|outcome| !matches!(outcome, native::EdgeDrag::Click)),
    };
    if (!committed || result.is_err())
        && (current != original || target.position() != origin.position())
    {
        // 保存失败或取消，恢复最后一次持久化的位置。
        layout_panel(app)?;
        sync_edge(app, &read_panel_settings(app)?)?;
    }
    if from_edge && !matches!(&result, Ok(false)) {
        block_hover_until_exit(app, handle)?;
    }
    result
}

pub fn remove_instance(app: &AppHandle, id: &str) -> AppResult<()> {
    hide_instance(app, id)?;
    crate::component_lifecycle::remove_instance(app, id)?;
    changed(app)
}

pub fn hide_instance(app: &AppHandle, id: &str) -> AppResult<()> {
    let i = instance(app, id)?;
    app.state::<Core>().store.presentation(
        id,
        i["location"].as_str().unwrap(),
        false,
        i["pinned"] == true,
    )?;
    crate::component_lifecycle::after_instance_hidden(app, id)?;
    save_instance_geometry(app, id)?;
    dispose(app, &format!("float-{id}"))?;
    dispose(app, &format!("detail-{id}"))?;
    if i["location"] == "panel" {
        // 前端按稳定实例标识移除一个组件；不销毁同面板其他实例的页面或连接。
        release_surface(app, "panel", Some(id))?;
    }
    changed(app)
}
fn save_instance_geometry(app: &AppHandle, id: &str) -> AppResult<()> {
    if let Some(w) = app.get_webview_window(&format!("float-{id}")) {
        save_geometry(&w)?;
    }
    Ok(())
}
/// 已持久归属和临时窗口共同回滚；目标完成 SDK ready 后才算切换成功。
pub fn move_to(app: &AppHandle, id: &str, location: &str) -> AppResult<()> {
    if hidden(app)? {
        return Err("请先恢复组件显示".into());
    }
    if !["desktop", "panel"].contains(&location) {
        return Err("未知展示位置".into());
    }
    let before = instance(app, id)?;
    let old = before["location"].as_str().unwrap();
    if old == location && before["visible"] == true {
        return show_instance(app, id);
    }
    let area = (old == "desktop" && location == "panel")
        .then(|| panel_placement_area(app))
        .transpose()?;
    let core = app.state::<Core>();
    let pinned = before["pinned"] == true;
    let panel_open = open_panel_window(app).is_some();
    let resize_for_embed = area.is_some() && panel_open && core.store.panel_groups()?.contains(id);
    save_instance_geometry(app, id)?;
    dispose(app, &format!("float-{id}"))?;
    dispose(app, &format!("detail-{id}"))?;
    if old == "panel" || location == "panel" {
        release_surface(app, "panel", Some(id))?;
    }
    let mut placement = None;
    let result: AppResult<()> = (|| {
        if let Some(area) = area {
            placement = Some(core.store.embed_in_panel(id, pinned, area)?);
            if resize_for_embed {
                layout_panel(app)?;
            }
        } else {
            core.store.presentation(id, location, true, pinned)?;
        }
        changed(app)?;
        show_instance(app, id)?;
        if app.state::<Core>().integration.is_some() {
            let core = app.state::<Core>();
            let mut fault = core.transfer_failure.lock().map_err(err)?;
            if fault.as_deref() == Some(&format!("{id}/{location}")) {
                *fault = None;
                return Err("受控失败：目标已完成实际 SDK 挂载".into());
            }
        }
        Ok(())
    })();
    if let Err(error) = result {
        dispose(app, &format!("float-{id}"))?;
        if panel_open {
            release_surface(app, "panel", Some(id))?;
        }
        let restore_panel_geometry = resize_for_embed && placement.is_some();
        if let Some(placement) = placement {
            core.store
                .rollback_panel_embed(id, before["visible"] == true, pinned, placement)?;
        } else {
            core.store
                .presentation(id, old, before["visible"] == true, pinned)?;
        }
        changed(app)?;
        // 状态快速回滚时前端快照可能合并；仅重建目标iframe，其他面板实例保留。
        if panel_open {
            app.emit("host:reload-instance", id).map_err(err)?;
        }
        let restore: AppResult<()> = (|| {
            if before["visible"] == true
                && (old == "desktop"
                    || panel_open && app.state::<Core>().store.panel_groups()?.contains(id))
            {
                show_instance(app, id)?;
            }
            if restore_panel_geometry {
                layout_panel(app)?;
            }
            Ok(())
        })();
        return match restore {
            Ok(()) => Err(format!("{error}；已恢复原展示")),
            Err(e) => Err(format!(
                "{error}；恢复原展示也失败：{e}，配置仍保留，请从管理重试"
            )),
        };
    }
    Ok(())
}
pub fn move_instance(app: &AppHandle, id: &str, floating: bool) -> AppResult<()> {
    move_to(app, id, if floating { "desktop" } else { "panel" })
}
pub fn restore_instance(app: &AppHandle, id: &str) -> AppResult<()> {
    let i = instance(app, id)?;
    move_to(app, id, i["location"].as_str().unwrap())
}
pub fn pin(app: &AppHandle, id: &str) -> AppResult<()> {
    let i = instance(app, id)?;
    if i["location"] != "desktop" || i["visible"] != true {
        return Err("只有可见桌面组件可以置顶".into());
    }
    let w = app
        .get_webview_window(&format!("float-{id}"))
        .ok_or("组件窗口尚未恢复")?;
    let pinned = native::toggle_pin(&w)?;
    if let Err(e) = app
        .state::<Core>()
        .store
        .presentation(id, "desktop", true, pinned)
    {
        native::toggle_pin(&w)?;
        return Err(e);
    }
    changed(app)
}
pub fn detail(app: &AppHandle, id: &str) -> AppResult<()> {
    detail_at(app, id, "quotes")
}
fn market_chart_key(page: &str) -> AppResult<Option<crate::alerts::MarketKey>> {
    let Some(chart) = page.strip_prefix("market-chart:") else {
        return Ok(None);
    };
    let mut fields = chart.split(':');
    let market = fields.next().unwrap_or_default();
    let symbol = fields.next().ok_or("行情详情缺少标的")?;
    let price_kind = match fields.next() {
        None | Some("last") => crate::alerts::PriceKind::Last,
        Some("mark") => crate::alerts::PriceKind::Mark,
        _ => return Err("行情详情价格来源无效".into()),
    };
    if fields.next().is_some() {
        return Err("行情详情参数无效".into());
    }
    let key = crate::alerts::MarketKey {
        market: market.into(),
        ..crate::alerts::MarketKey::binance(symbol, price_kind)
    };
    key.validate()?;
    Ok(Some(key))
}

pub fn detail_capability(page: &str) -> AppResult<Option<&'static str>> {
    match page {
        "quotes" | "rules" | "history" => Ok(None),
        "cloud-workbench" => Ok(Some(crate::cloud_workbench::CAPABILITY)),
        "binance-account" => Ok(Some(crate::binance_account::READ)),
        "pomodoro-scenes" | "pomodoro-settings" | "pomodoro-history" => Ok(Some("focus.pomodoro")),
        page if market_chart_key(page)?.is_some() => Ok(Some("market.chart")),
        _ => Err("未知详情页".into()),
    }
}
pub fn detail_at(app: &AppHandle, id: &str, page: &str) -> AppResult<()> {
    detail_capability(page)?;
    if hidden(app)? || instance(app, id)?["visible"] != true {
        return Err("请先显示组件".into());
    }
    show_detail(app, id, page)
}

pub(crate) fn market_preview_chart_allowed(
    app: &AppHandle,
    label: &str,
    panel_view_id: Option<&str>,
    id: &str,
    require_window: bool,
) -> AppResult<bool> {
    use rusqlite::OptionalExtension;
    let core = app.state::<Core>();
    if hidden(app)? {
        return Ok(false);
    }
    let location = if label == "panel" {
        let same_panel = {
            let state = core.visibility.lock().map_err(err)?;
            !state.panel_parked
                && state
                    .panel_view
                    .as_ref()
                    .is_some_and(|view| Some(view.id.as_str()) == panel_view_id)
        };
        if !same_panel
            || (require_window && open_panel_window(app).is_none())
            || !core.store.panel_groups()?.contains(id)
        {
            return Ok(false);
        }
        "panel"
    } else if label.strip_prefix("float-") == Some(id)
        && (!require_window || app.get_webview_window(label).is_some())
    {
        "desktop"
    } else {
        return Ok(false);
    };
    let manifest: Option<String> = core
        .store
        .db
        .lock()
        .map_err(err)?
        .query_row(
            "SELECT p.manifest FROM widget_instances i JOIN widget_packages p ON p.id=i.package_id
             WHERE i.id=?1 AND i.visible=1 AND i.location=?2 AND p.id=?3",
            rusqlite::params![id, location, crate::alert_notice::MARKET_PACKAGE],
            |row| row.get(0),
        )
        .optional()
        .map_err(err)?;
    let Some(manifest) = manifest else {
        return Ok(false);
    };
    let manifest: crate::widgets::Manifest = serde_json::from_str(&manifest).map_err(err)?;
    Ok(manifest
        .capabilities
        .iter()
        .any(|capability| capability == "market.chart"))
}

pub(crate) fn dispatch_market_preview_chart(
    app: &AppHandle,
    label: String,
    panel_view_id: Option<String>,
    instance: String,
    key: crate::alerts::MarketKey,
    early: Option<crate::market_frame::EarlyDetail>,
) {
    let click = MarketChartClick {
        instance,
        key,
        early,
    };
    if label == "panel" {
        let core = app.state::<Core>();
        let state = core.visibility.lock();
        if let Ok(mut state) = state {
            if let Some(view) = state.panel_view.as_mut().filter(|view| {
                view.accepts_chart_click
                    && view.chart_click.is_none()
                    && Some(view.id.as_str()) == panel_view_id.as_deref()
            }) {
                view.chart_click = Some(click);
                return;
            }
        }
    }
    dispatch(app, move |app| {
        open_market_preview_chart(app, &label, panel_view_id.as_deref(), click).map(|_| ())
    });
}

fn open_market_preview_chart(
    app: &AppHandle,
    label: &str,
    panel_view_id: Option<&str>,
    click: MarketChartClick,
) -> AppResult<bool> {
    if !market_preview_chart_allowed(app, label, panel_view_id, &click.instance, true)? {
        return Ok(false);
    }
    show_detail_with_frame(
        app,
        &click.instance,
        &market_chart_page(&click.key),
        click.early,
    )?;
    Ok(true)
}

fn market_chart_page(key: &crate::alerts::MarketKey) -> String {
    let price = match key.price_kind {
        crate::alerts::PriceKind::Last => "last",
        crate::alerts::PriceKind::Mark => "mark",
    };
    format!("market-chart:{}:{}:{price}", key.market, key.symbol)
}

pub(crate) fn open_market_alert_chart(
    app: &AppHandle,
    key: &crate::alerts::MarketKey,
) -> AppResult<()> {
    key.validate()?;
    let Some(instance) = instances(app)?
        .into_iter()
        .filter(|entry| entry["packageId"] == crate::alert_notice::MARKET_PACKAGE)
        .max_by_key(|entry| entry["visible"] == true)
    else {
        show(app, true)?;
        return Err("找不到行情组件实例，请从组件库添加后打开 K 线".into());
    };
    let id = instance["id"].as_str().ok_or("行情组件实例无效")?;
    show_detail(app, id, &market_chart_page(key))
}

fn show_detail(app: &AppHandle, id: &str, page: &str) -> AppResult<()> {
    show_detail_with_frame(app, id, page, None)
}

fn show_detail_with_frame(
    app: &AppHandle,
    id: &str,
    page: &str,
    early: Option<crate::market_frame::EarlyDetail>,
) -> AppResult<()> {
    let label = format!("detail-{id}");
    let existing = app.get_webview_window(&label);
    let chart_key = market_chart_key(page)?;
    let preview = early
        .as_ref()
        .map(|frame| frame.request.clone())
        .or_else(|| {
            chart_key.and_then(|key| {
                crate::business::prepare_market_detail(
                    app,
                    id,
                    key,
                    existing.is_none() && market_frame_enabled(app),
                )
            })
        });
    let w = if let Some(w) = existing {
        app.state::<Core>()
            .visibility
            .lock()
            .map_err(err)?
            .market_previews
            .remove(&format!("{label}/{id}"));
        w
    } else {
        let query = url::form_urlencoded::Serializer::new(String::new())
            .append_pair("detail", id)
            .append_pair("page", page)
            .finish();
        let (width, height) = if page.starts_with("market-chart:")
            || matches!(page, "cloud-workbench" | "binance-account")
        {
            (1120., 760.)
        } else {
            (820., 740.)
        };
        let create = || build(app, &label, format!("detail.html?{query}"), width, height);
        if let Some(request) = preview {
            let handle = app.clone();
            let frame_label = label.clone();
            let instance = id.to_owned();
            let started = Instant::now();
            let built = tauri::Wry::with_before_webview(
                &label,
                move |owner| {
                    if let Some(frame) = crate::market_frame::Preview::start_detail(
                        &handle,
                        &frame_label,
                        &instance,
                        owner,
                        request,
                        early,
                    ) {
                        if let Err(error) = handoff_market_frames(
                            &handle,
                            &frame_label,
                            started,
                            [(instance, frame)],
                        ) {
                            handle.state::<Core>().report(error);
                        }
                    }
                },
                create,
            );
            if built.is_err() {
                let _ = release_surface(app, &label, Some(id));
            }
            built?
        } else {
            create()?
        }
    };
    clamp(&w)?;
    w.show().map_err(err)?;
    w.set_focus().map_err(err)?;
    app.emit_to(&label, "host:detail-page", page).map_err(err)
}
pub fn hide_all(app: &AppHandle) -> AppResult<()> {
    app.state::<Core>()
        .jobs
        .hide_all(&app.state::<Core>().store)?;
    app.state::<Core>().jobs.cleanup(app)?;
    app.state::<Core>().assistant.cancel_all()?;
    app.state::<Core>().assistant.cleanup(app)?;
    save_all_geometry(app)?;
    app.state::<Core>()
        .store
        .save_preference("hidden_all", "true")?;
    app.state::<Core>().pomodoro_windows.suspend_all()?;
    {
        let core = app.state::<Core>();
        let mut v = core.visibility.lock().map_err(err)?;
        v.hidden = true;
    }
    set_panel_foreground(false);
    desktop_edge::hide(app, true)?;
    for label in app
        .webview_windows()
        .keys()
        .filter(|l| !l.starts_with("trial-"))
        .cloned()
        .collect::<Vec<_>>()
    {
        dispose(app, &label)?;
    }
    Ok(())
}

fn preview_saved_desktop_markets(
    app: &AppHandle,
    desktop: &[(&str, &serde_json::Value)],
    opening_panel: bool,
) -> Option<std::collections::HashMap<String, DesktopMarketPreview>> {
    use crate::alert_notice::MARKET_PACKAGE;
    use crate::market_frame::{Preview, WatchTarget};
    let core = app.state::<Core>();
    if (!opening_panel && desktop.len() < 2)
        || !desktop
            .iter()
            .any(|(_, state)| state["packageId"] == MARKET_PACKAGE)
        || !market_frame_enabled(app)
        || core
            .integration
            .as_ref()
            .and_then(crate::integration::Config::market_desktop_restore_compare)
            == Some(false)
        || app
            .webview_windows()
            .keys()
            .any(|label| label.starts_with("float-"))
    {
        return None;
    }
    // 已保存的位置可以在浏览器建窗前确定。不确定位置时交给原有桌面排布即时计算。
    let placements = desktop
        .iter()
        .map(|(id, state)| {
            let label = format!("float-{id}");
            let saved = core.store.window_layout(&label).ok()??;
            let placement = desktop_placement(app, id, Some(&saved)).ok()?;
            Some((*id, *state, placement))
        })
        .collect::<Option<Vec<_>>>()?;
    let targets = placements
        .iter()
        .filter_map(|(id, state, placement)| {
            let rect = placement.rect();
            (state["packageId"] == MARKET_PACKAGE
                && !placements.iter().any(|(other, _, other_placement)| {
                    other != id && windows_overlap(rect, other_placement.rect())
                }))
            .then(|| WatchTarget {
                label: format!("float-{id}"),
                instance: (*id).to_owned(),
                rect,
                desktop_child: state["pinned"] != true,
            })
        })
        .collect::<Vec<_>>();
    let started = Instant::now();
    let mut previews = Preview::start_many(app, targets)
        .into_iter()
        .collect::<std::collections::HashMap<_, _>>();
    Some(
        placements
            .into_iter()
            .filter_map(|(id, _, placement)| {
                previews.remove(id).map(|preview| {
                    (
                        id.to_owned(),
                        DesktopMarketPreview {
                            placement,
                            started,
                            preview,
                        },
                    )
                })
            })
            .collect(),
    )
}

pub fn restore(app: &AppHandle) -> AppResult<()> {
    restore_views(app, false)
}

fn restore_views(app: &AppHandle, opening_panel: bool) -> AppResult<()> {
    app.state::<Core>()
        .store
        .save_preference("hidden_all", "false")?;
    {
        let core = app.state::<Core>();
        let mut v = core.visibility.lock().map_err(err)?;
        v.hidden = false;
    }
    let mut errors = Vec::new();
    let instances = instances(app)?;
    let desktop = instances
        .iter()
        .filter(|i| i["visible"] == true && i["location"] == "desktop")
        .filter_map(|i| i["id"].as_str().map(|id| (id, i)))
        .collect::<Vec<_>>();
    let mut previews =
        preview_saved_desktop_markets(app, &desktop, opening_panel).unwrap_or_default();
    // 快捷键同时请求侧栏时，先交付两处行情首帧。桌面浏览器建窗及错误观察留在后面。
    let mut panel_to_raise = None;
    if opening_panel {
        if let Err(error) = show_panel(app, true) {
            errors.push(error);
        } else if desktop.iter().any(|(_, state)| state["pinned"] == true) {
            panel_to_raise = Some(panel_scene());
        }
    }
    let mut pending = Vec::new();
    for (id, state) in desktop {
        let result = if let Some(preview) = previews.remove(id) {
            let label = format!("float-{id}");
            create_desktop_window(app, id, &label, state, Some(preview))
                .map(|window| pending.push((id, window)))
        } else {
            show_desktop_instance(app, id, state)
        };
        if let Err(e) = result {
            errors.push(e);
        }
    }
    // 已附着窗口的握手和载入错误观察可与后续窗口初始化重叠。
    for (id, window) in pending {
        if let Err(e) = finish_desktop_instance(app, id, &window) {
            errors.push(e);
        }
    }
    if !scene_is_foreground(panel_scene()) {
        show_edge(app, &read_panel_settings(app)?)?;
    } else if panel_to_raise == Some(panel_scene()) {
        // 后创建的置顶桌面组件可能遮住侧栏。只调整本次打开的面板，不重新抢焦点。
        if let Some(panel) = open_panel_window(app) {
            native::set_panel_layer(&panel, true, false)?;
        }
    }
    changed(app)?;
    if errors.is_empty() {
        Ok(())
    } else {
        Err(errors.join("；"))
    }
}
pub fn toggle(app: &AppHandle) -> AppResult<()> {
    if hidden(app)? {
        if app
            .state::<Core>()
            .integration
            .as_ref()
            .and_then(crate::integration::Config::market_hidden_panel_compare)
            == Some(false)
        {
            restore(app)?;
            return show_panel(app, true);
        }
        return restore_views(app, true);
    }
    if !scene_is_foreground(panel_scene()) {
        return show_panel(app, true);
    }
    // 锁定面板可能仍被宿主记为前台，但 Windows 已取消实际置顶。
    if panel_locked(app)?
        && app
            .get_webview_window("panel")
            .as_ref()
            .map(native::panel_is_topmost)
            .transpose()?
            == Some(false)
    {
        return show_panel(app, true);
    }
    collapse(app)
}

pub fn toggle_locked_panel(app: &AppHandle) -> AppResult<()> {
    let open = open_panel_window(app).is_some();
    let was_locked = panel_locked(app)?;
    let locked = !open;
    if locked != was_locked {
        save_panel_lock(app, locked)?;
    }
    let result = if open { collapse(app) } else { toggle(app) };
    if let Err(error) = result {
        if locked != was_locked && open_panel_window(app).is_some() == open {
            if let Err(restore) = save_panel_lock(app, was_locked) {
                return Err(format!("{error}；恢复面板锁定失败：{restore}"));
            }
        }
        return Err(error);
    }
    Ok(())
}

pub(crate) fn dismiss_from_outside(app: &AppHandle, scene: u64) -> AppResult<()> {
    if scene_is_foreground(scene) && panel_scene() == scene && !hidden(app)? {
        collapse(app)?;
    }
    Ok(())
}
pub fn clamp(w: &WebviewWindow) -> AppResult<()> {
    if w.label().starts_with("float-") {
        return native::clamp_desktop(w);
    }
    if let Some(m) = w
        .current_monitor()
        .map_err(err)?
        .or(w.primary_monitor().map_err(err)?)
    {
        let a = m.work_area();
        let sz = w.outer_size().map_err(err)?;
        let p = w.outer_position().map_err(err)?;
        if sz.width > a.size.width || sz.height > a.size.height {
            w.set_size(tauri::PhysicalSize::new(
                sz.width.min(a.size.width),
                sz.height.min(a.size.height),
            ))
            .map_err(err)?;
        }
        let sz = w.outer_size().map_err(err)?;
        w.set_position(tauri::PhysicalPosition::new(
            p.x.clamp(
                a.position.x,
                a.position.x + a.size.width.saturating_sub(sz.width) as i32,
            ),
            p.y.clamp(
                a.position.y,
                a.position.y + a.size.height.saturating_sub(sz.height) as i32,
            ),
        ))
        .map_err(err)?;
    }
    Ok(())
}
pub fn repair(app: &AppHandle) -> AppResult<()> {
    layout_panel(app)?;
    for w in app.webview_windows().values() {
        // 专用窗允许收起到工作区外；几何和缩放由其协调器处理。
        if w.label().starts_with("pomodoro-window-") {
            continue;
        }
        if !matches!(w.label(), "panel" | "edge") {
            clamp(w)?;
        }
        if w.label().starts_with("float-") {
            let i = instance(app, w.label().trim_start_matches("float-"))?;
            if native::check_attachment(w, i["pinned"] == true).is_err() {
                let r = native::describe(w);
                native::attach(
                    w,
                    r["rect"]["left"].as_i64().unwrap_or(0) as i32,
                    r["rect"]["top"].as_i64().unwrap_or(0) as i32,
                )?;
                if i["pinned"] == true {
                    native::toggle_pin(w)?;
                }
            }
        }
    }
    if let Some(w) = app.get_webview_window("edge") {
        position_edge(app, &w)?;
    }
    if desktop_edge::handle().is_some() {
        let settings = read_panel_settings(app)?;
        let area = work_area(&dock_monitor(app, &settings)?);
        desktop_edge::place(
            app,
            edge_visual(area, settings.edge_style, settings.edge),
            false,
        )?;
    }
    Ok(())
}
pub fn destroy_views(app: &AppHandle) -> AppResult<()> {
    hide_all(app)
}

#[cfg(test)]
mod document_drop_tests {
    use super::*;

    #[test]
    fn island_geometry_places_default_near_top_and_keeps_saved_offsets_in_view() {
        let area = WorkArea {
            left: -1600,
            top: 30,
            width: 1600,
            height: 900,
            scale_factor: 1.25,
        };
        assert_eq!(island_geometry(area, 72, None), (-1019, 45, 438, 90));
        assert_eq!(
            island_geometry(area, 48, Some((50., 30.))),
            (-1537, 68, 438, 60)
        );
        assert_eq!(
            island_geometry(area, 800, Some((50., 300.))),
            (-1537, 30, 438, 900)
        );
    }

    #[test]
    fn panel_waits_three_seconds_after_leaving_and_resets_on_return() {
        let start = Instant::now();
        let at = |milliseconds| start + Duration::from_millis(milliseconds);
        let mut presence = PanelPresence::default();
        assert!(!presence.update(false, at(0)));
        assert!(!presence.update(false, at(3_000)));
        assert!(!presence.update(true, at(4_000)));
        assert!(!presence.update(false, at(4_100)));
        assert!(!presence.update(false, at(7_099)));
        assert!(!presence.update(true, at(7_100)));
        assert!(!presence.update(false, at(7_200)));
        assert!(presence.update(false, at(10_200)));
    }

    #[test]
    fn panel_scroll_survives_window_recreation_and_stale_view_cannot_overwrite_it() {
        let view = |id: &str| {
            Some(PanelView {
                id: id.into(),
                ready_at: None,
                accepts_chart_click: false,
                chart_click: None,
            })
        };
        let mut state = Visibility {
            panel_view: view("first"),
            ..Default::default()
        };
        let position = PanelScroll {
            left: 10.,
            top: 340.,
        };
        let group = Some("work".to_owned());
        state
            .update_panel_view(
                "first",
                PanelViewUpdate::Scroll {
                    group: group.clone(),
                    position,
                },
            )
            .unwrap();
        state.panel_view = view("second");
        state
            .update_panel_view("first", PanelViewUpdate::Ready)
            .unwrap();
        state
            .update_panel_view(
                "first",
                PanelViewUpdate::Scroll {
                    group: group.clone(),
                    position: PanelScroll::default(),
                },
            )
            .unwrap();
        assert!(state.panel_view.as_ref().unwrap().ready_at.is_none());
        assert_eq!(state.panel_scroll[&group], position);
        state
            .update_panel_view("second", PanelViewUpdate::Ready)
            .unwrap();
        assert!(state.panel_view.unwrap().ready_at.is_some());
        assert!(state.ready.is_empty());
    }

    #[test]
    fn hiding_one_panel_instance_preserves_other_session_tokens_and_windows() {
        let session = |instance: &str, window: &str| crate::widgets::Session {
            instance: instance.into(),
            package_digest: None,
            window: window.into(),
            shared_cursor: None,
            preview: None,
        };
        let mut sessions = std::collections::HashMap::from([
            ("hidden-panel".into(), session("first", "panel")),
            ("other-panel".into(), session("second", "panel")),
            ("first-detail".into(), session("first", "detail-first")),
            ("similar-id".into(), session("first-2", "panel")),
        ]);
        assert_eq!(
            take_surface_sessions(&mut sessions, "panel", Some("first")),
            std::collections::HashSet::from(["hidden-panel".into()])
        );
        assert_eq!(sessions.len(), 3);
        assert_eq!(sessions["other-panel"].instance, "second");
        assert!(sessions.contains_key("first-detail"));
        assert!(sessions.contains_key("similar-id"));
        assert_eq!(take_surface_sessions(&mut sessions, "panel", None).len(), 2);
        assert!(sessions.contains_key("first-detail"));
    }

    #[test]
    fn detail_pages_are_fixed_and_pomodoro_requires_its_capability() {
        for page in ["pomodoro-scenes", "pomodoro-settings", "pomodoro-history"] {
            assert_eq!(detail_capability(page).unwrap(), Some("focus.pomodoro"));
        }
        assert_eq!(detail_capability("quotes").unwrap(), None);
        for page in [
            "https://example.com",
            "../pomodoro-scenes",
            "pomodoro-scenes?instance=other",
            "unknown",
        ] {
            assert!(detail_capability(page).is_err());
        }
    }

    #[test]
    fn html_drop_only_applies_to_formal_windows_with_document_components() {
        let store = crate::store::Store::open(
            std::env::temp_dir().join(format!("souldesk-drop-{}", uuid::Uuid::new_v4())),
        )
        .unwrap();
        for package in ["local.fixture.surface", "local.souldesk.widgetjs.convert"] {
            let staged = crate::widgets::stage_bytes(
                &store,
                crate::presets::find(package)
                    .unwrap()
                    .unwrap()
                    .archive()
                    .unwrap(),
            )
            .unwrap();
            crate::widgets::activate(&store, &staged).unwrap();
        }
        let clock = crate::widgets::create_instance(&store, "local.fixture.surface").unwrap();
        let document =
            crate::widgets::create_instance(&store, "local.souldesk.widgetjs.convert").unwrap();
        assert!(!html_drop_for_window(&store, "main").unwrap());
        assert!(!html_drop_for_window(&store, "trial-documents").unwrap());
        assert!(!html_drop_for_window(&store, &format!("float-{clock}")).unwrap());
        assert!(html_drop_for_window(&store, &format!("float-{document}")).unwrap());
        assert!(!html_drop_for_window(&store, "panel").unwrap());
        store.presentation(&document, "panel", true, false).unwrap();
        assert!(html_drop_for_window(&store, "panel").unwrap());
        store
            .presentation(&document, "panel", false, false)
            .unwrap();
        assert!(!html_drop_for_window(&store, "panel").unwrap());
    }
}

#[cfg(windows)]
use crate::desktop_native as native;

/// 工作区/缩放变化时才重排；桌面附着失效会报告并尝试恢复，不改成浮窗。
pub fn monitor_changes(app: &AppHandle) -> AppResult<()> {
    let signature = serde_json::to_string(
        &app.available_monitors()
            .map_err(err)?
            .iter()
            .map(|m| {
                let a = m.work_area();
                serde_json::json!([
                    m.name(),
                    a.position.x,
                    a.position.y,
                    a.size.width,
                    a.size.height,
                    m.scale_factor()
                ])
            })
            .collect::<Vec<_>>(),
    )
    .map_err(err)?;
    let changed = {
        let core = app.state::<Core>();
        let mut v = core.visibility.lock().map_err(err)?;
        let changed = v.monitors != signature;
        v.monitors = signature;
        changed
    };
    if changed {
        app.state::<Core>().assistant.monitor_changed(app)?;
        repair(app)?;
    }
    if let Some(edge) = edge_handle(app) {
        if let Err(error) = native::sync_edge_layer(edge, false) {
            app.state::<Core>().report(error);
        }
    }
    if let Some(panel) = app.get_webview_window("panel") {
        if let Err(error) =
            native::maintain_panel_layer(&panel, scene_is_foreground(panel_scene()), false)
        {
            app.state::<Core>().report(error);
        }
    }
    for w in app
        .webview_windows()
        .values()
        .filter(|w| w.label().starts_with("float-"))
    {
        let id = w.label().trim_start_matches("float-");
        let i = instance(app, id)?;
        if let Err(e) = native::check_attachment(w, i["pinned"] == true) {
            app.state::<Core>().report(e);
            repair(app)?;
        }
    }
    Ok(())
}

pub fn resize_instance(app: &AppHandle, id: &str, width: u32, height: u32) -> AppResult<()> {
    let before = instance(app, id)?;
    if before["location"] == "panel" {
        let layouts = app.state::<Core>().store.panel_layouts()?;
        let old = &layouts[id];
        app.state::<Core>().store.save_panel_layout(
            id,
            crate::panel::Layout {
                x: old["x"].as_f64().unwrap_or(0.0),
                y: old["y"].as_f64().unwrap_or(0.0),
                width: width as f64,
                height: height as f64,
            },
        )?;
        return changed(app);
    }
    crate::widgets::set_instance_size(&app.state::<Core>().store, id, width, height)?;
    let result: AppResult<()> = (|| {
        if let Some(w) = app.get_webview_window(&format!("float-{id}")) {
            let r = native::describe(&w);
            let scale = w.scale_factor().map_err(err)?;
            native::place(
                &w,
                r["rect"]["left"].as_i64().unwrap_or(0) as i32,
                r["rect"]["top"].as_i64().unwrap_or(0) as i32,
                (width as f64 * scale).round() as u32,
                (height as f64 * scale).round() as u32,
                false,
            )?;
            clamp(&w)?;
            save_geometry(&w)?;
        }
        Ok(())
    })();
    if result.is_err() {
        app.state::<Core>()
            .store
            .db
            .lock()
            .map_err(err)?
            .execute(
                "UPDATE widget_instances SET width=?1,height=?2 WHERE id=?3",
                rusqlite::params![before["width"].as_u64(), before["height"].as_u64(), id],
            )
            .map_err(err)?;
    }
    result
}
