//! 实际面板和详情 WebView 使用同一回环行情夹具。计时止于宿主向真实组件返回有效数据。
use super::*;
use std::{
    collections::{HashMap, HashSet},
    sync::Mutex,
};
mod recovery;
pub(super) use recovery::execute as execute_real_recovery;

const SYMBOLS: [&str; 4] = ["BTCUSDT", "ETHUSDT", "SOLUSDT", "BNBUSDT"];
const PACKAGE: &str = "local.souldesk.market";

struct Observation {
    at: Instant,
    label: String,
    quotes: usize,
    offline_quotes: usize,
    rows: Vec<(String, Vec<u64>)>,
    bootstrap: Option<Value>,
    painted: bool,
    directory: Option<(usize, usize, bool)>,
    candle_payload: Option<(usize, usize)>,
    quote_bytes: Option<usize>,
    session_opened: bool,
    detail_webview_ready: bool,
    detail_snapshot_bytes: Option<usize>,
}

static OBSERVED: Mutex<Vec<Observation>> = Mutex::new(Vec::new());
static PANEL_OPEN: Mutex<Option<(Value, Instant)>> = Mutex::new(None);
struct NativeFrame {
    label: String,
    instance: String,
    hwnd: usize,
    rect: Option<[i32; 4]>,
    at: Instant,
    utc_ms: u64,
    quotes: usize,
    charts: usize,
    refresh: bool,
    visible_at_paint: bool,
    thread: u32,
}

static NATIVE_FRAMES: Mutex<Vec<NativeFrame>> = Mutex::new(Vec::new());

#[derive(Clone)]
struct NativeChartTarget {
    label: String,
    instance: String,
    visual: usize,
    input: usize,
    hidden_parent: Option<usize>,
    point: windows_sys::Win32::Foundation::POINT,
    at: Instant,
    click: Option<(Instant, MarketKey)>,
    clicks: usize,
}

static NATIVE_CHART_TARGETS: Mutex<Vec<NativeChartTarget>> = Mutex::new(Vec::new());

pub(crate) fn observe_native_chart_target(
    app: &AppHandle,
    label: &str,
    instance: &str,
    visual: usize,
    input: usize,
    point: windows_sys::Win32::Foundation::POINT,
) {
    if app
        .state::<Core>()
        .integration
        .as_ref()
        .is_some_and(Config::market_native_frame)
    {
        if let Ok(mut samples) = NATIVE_CHART_TARGETS.lock() {
            use windows_sys::Win32::UI::WindowsAndMessaging::{
                GetParent, IsChild, IsWindowVisible,
            };
            let hidden_parent = unsafe {
                let parent = GetParent(visual as _);
                (!parent.is_null()
                    && GetParent(input as _) == parent
                    && IsChild(parent, visual as _) != 0
                    && IsChild(parent, input as _) != 0
                    && IsWindowVisible(visual as _) == 0
                    && IsWindowVisible(input as _) == 0)
                    .then_some(parent as usize)
            };
            samples.push(NativeChartTarget {
                label: label.into(),
                instance: instance.into(),
                visual,
                input,
                hidden_parent,
                point,
                at: Instant::now(),
                click: None,
                clicks: 0,
            });
        }
    }
}

pub(crate) fn observe_native_chart_click(app: &AppHandle, input: usize, key: &MarketKey) {
    if app
        .state::<Core>()
        .integration
        .as_ref()
        .is_some_and(Config::market_native_frame)
    {
        if let Ok(mut samples) = NATIVE_CHART_TARGETS.lock() {
            if let Some(target) = samples
                .iter_mut()
                .rev()
                .find(|sample| sample.input == input)
            {
                target.click = Some((Instant::now(), key.clone()));
                target.clicks += 1;
            }
        }
    }
}

pub(crate) fn observe_native_market_frame(
    app: &AppHandle,
    label: &str,
    instance: &str,
    hwnd: usize,
    quotes: usize,
    charts: usize,
    at: Instant,
    refresh: bool,
) {
    if app
        .state::<Core>()
        .integration
        .as_ref()
        .is_some_and(Config::market_native_frame)
    {
        if let Ok(mut samples) = NATIVE_FRAMES.lock() {
            use windows_sys::Win32::{
                Foundation::{HWND, RECT},
                UI::WindowsAndMessaging::{GetWindowRect, IsWindowVisible},
            };
            let mut bounds = RECT::default();
            let rect = (label.starts_with("detail-")
                && unsafe { GetWindowRect(hwnd as HWND, &mut bounds) } != 0)
                .then_some([bounds.left, bounds.top, bounds.right, bounds.bottom]);
            samples.push(NativeFrame {
                label: label.into(),
                instance: instance.into(),
                hwnd,
                rect,
                at,
                utc_ms: crate::store::now_ms(),
                quotes,
                charts,
                refresh,
                visible_at_paint: unsafe { IsWindowVisible(hwnd as HWND) } != 0,
                thread: unsafe { windows_sys::Win32::System::Threading::GetCurrentThreadId() },
            });
        }
    }
}

pub(crate) fn observe_panel_open(
    app: &AppHandle,
    created: bool,
    parked: bool,
    webview: Duration,
    webview_ready: Instant,
    shell: (Duration, Option<Instant>),
    total: Duration,
    detail_opened: bool,
    slide: Option<(Duration, crate::desktop_native::PanelSlideTiming)>,
) {
    if app
        .state::<Core>()
        .integration
        .as_ref()
        .and_then(Config::panel_reuse)
        .is_none()
    {
        return;
    }
    if let Ok(mut sample) = PANEL_OPEN.lock() {
        *sample = Some((
            json!({
                "createdWebView":created,"reusedWebView":parked,
                "webviewCreateMs":webview.as_millis(),"shellReadyWaitMs":shell.0.as_millis(),
                "shellReadyAfterWebviewMs":shell.1.map(|at| at.saturating_duration_since(webview_ready).as_millis()),
                "openActionMs":total.as_millis(),
                "detailOpenedBeforePanelFocus":detail_opened,
                "slideMs":slide.as_ref().map(|(time, _)| time.as_millis()),
                "slideFrames":slide.as_ref().map(|(_, timing)| timing.frames),
                "slideTiming":slide.as_ref().map(|(_, timing)| timing).filter(|timing| timing.start_utc_ms != 0)
            }),
            webview_ready,
        ));
    }
}

pub(crate) fn observe(label: &str, method: &str, result: &Value) {
    if label != "panel" && !label.starts_with("detail-") && !label.starts_with("float-") {
        return;
    }
    let watchlist_bootstrap = method == "market.openWatchlist";
    let chart_bootstrap = method == "market.openChart";
    let is_bootstrap = watchlist_bootstrap || chart_bootstrap;
    let session_opened = method == "host.sessionOpened";
    let detail_webview_ready = method == "host.detailWebviewReady";
    let detail_snapshot_bytes = if method == "host.detailSnapshot" {
        serde_json::to_vec(result).ok().map(|bytes| bytes.len())
    } else {
        None
    };
    let directory = if method == "market.instruments" {
        Some(result)
    } else if watchlist_bootstrap {
        result.get("directory")
    } else {
        None
    }
    .map(|body| {
        let rows = body
            .as_array()
            .or_else(|| body["items"].as_array())
            .map_or(0, Vec::len);
        let bytes = serde_json::to_vec(body).map_or(0, |json| json.len());
        (rows, bytes, method == "market.instruments")
    });
    let quote_delivery = matches!(method, "market.poll" | "market.next");
    let quote_bytes =
        quote_delivery.then(|| serde_json::to_vec(result).map_or(0, |json| json.len()));
    let observed_quotes = if chart_bootstrap {
        result.get("quotes")
    } else if watchlist_bootstrap || quote_delivery {
        result[if watchlist_bootstrap {
            "quotes"
        } else {
            "data"
        }]
        .get("quotes")
    } else {
        None
    }
    .and_then(Value::as_array)
    .map_or(&[][..], Vec::as_slice);
    let count_quotes = |quality| {
        observed_quotes
            .iter()
            .filter(|quote| {
                quote["quality"] == quality
                    && quote["key"]["priceKind"] == "last"
                    && quote["price"].is_string()
            })
            .count()
    };
    let quotes = count_quotes("fresh");
    let offline_quotes = count_quotes("unavailable");
    let candle_update =
        matches!(method, "market.viewCandles" | "market.nextCandles") && result.is_array();
    let series = if watchlist_bootstrap {
        result["series"].as_array().map_or(&[][..], Vec::as_slice)
    } else if chart_bootstrap {
        result
            .get("series")
            .filter(|value| !value.is_null())
            .map_or(&[][..], std::slice::from_ref)
    } else if candle_update {
        result.as_array().map_or(&[][..], Vec::as_slice)
    } else if method == "market.candles" && !result.is_null() {
        std::slice::from_ref(result)
    } else {
        &[]
    };
    let candle_payload = candle_update.then(|| {
        let rows = series
            .iter()
            .filter_map(|item| item["rows"].as_array())
            .map(Vec::len)
            .sum();
        let bytes = serde_json::to_vec(result).map_or(0, |json| json.len());
        (rows, bytes)
    });
    let rows = series
        .iter()
        .filter_map(|series| {
            let rows = series["rows"]
                .as_array()?
                .iter()
                .filter_map(|row| {
                    (row["closed"] == true)
                        .then(|| row["time"].as_u64())
                        .flatten()
                })
                .collect::<Vec<_>>();
            (rows.len() >= 2 || (!rows.is_empty() && series["windowStart"].is_number())).then(
                || {
                    (
                        series["key"]["symbol"]
                            .as_str()
                            .unwrap_or_default()
                            .to_owned(),
                        rows,
                    )
                },
            )
        })
        .collect::<Vec<_>>();
    let painted = method == "market.surfacePainted";
    if quotes == 0
        && offline_quotes == 0
        && rows.is_empty()
        && !is_bootstrap
        && !painted
        && directory.is_none()
        && candle_payload.is_none()
        && quote_bytes.is_none()
        && !session_opened
        && !detail_webview_ready
        && detail_snapshot_bytes.is_none()
    {
        return;
    }
    let bootstrap = is_bootstrap.then(|| {
        let by_stream = series
            .iter()
            .filter(|item| {
                item["sourceNow"]
                    .as_u64()
                    .zip(item["liveAt"].as_u64())
                    .is_some_and(|(now, at)| now.saturating_sub(at) < 5_000)
            })
            .count();
        json!({"freshQuotes":quotes,"readySeries":rows.len(),"streamingSeries":by_stream,
            "closedRows":rows.iter().map(|(_, values)| values.len()).sum::<usize>()})
    });
    if let Ok(mut samples) = OBSERVED.lock() {
        samples.push(Observation {
            at: Instant::now(),
            label: label.into(),
            quotes,
            offline_quotes,
            rows,
            bootstrap,
            painted,
            directory,
            candle_payload,
            quote_bytes,
            session_opened,
            detail_webview_ready,
            detail_snapshot_bytes,
        });
    }
}

pub(super) fn prepare(c: &Config) -> AppResult<()> {
    let store = Store::open(c.root.clone())?;
    if let Some(source) = std::env::var_os("SOULDESK_INTEGRATION_MARKET_CATALOG") {
        let source = PathBuf::from(source);
        if c.market_startup_catalog().is_none()
            || !source.is_absolute()
            || !source
                .file_name()
                .and_then(|name| name.to_str())
                .is_some_and(|name| name.starts_with("desktop-integration-"))
            || !source.join("isolated-test-data.marker").is_file()
        {
            return Err("只允许从独立行情验收目录读取启动目录".into());
        }
        let previous = rusqlite::Connection::open_with_flags(
            source.join("workbench.sqlite"),
            rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY,
        )
        .map_err(err)?;
        let key = "market_startup_catalog:usd_m";
        let raw: String = previous
            .query_row(
                "SELECT value FROM app_settings WHERE key=?1 AND length(CAST(value AS BLOB))<=16384",
                [key],
                |row| row.get(0),
            )
            .map_err(err)?;
        store.save_preference(key, &raw)?;
    }
    if let Some(source) = std::env::var_os("SOULDESK_INTEGRATION_MARKET_CACHE") {
        let source = PathBuf::from(source);
        if !c.market_native_frame()
            || !source.is_absolute()
            || source.file_name().and_then(|name| name.to_str()) != Some("market-cache.sqlite")
            || !source
                .parent()
                .is_some_and(|root| root.join("isolated-test-data.marker").is_file())
        {
            return Err("只允许从已完成的隔离运行读取行情缓存".into());
        }
        let snapshot = rusqlite::Connection::open_with_flags(
            source,
            rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY,
        )
        .map_err(err)?;
        let target = c.root.join("market-cache.sqlite");
        snapshot
            .execute(
                "VACUUM INTO ?1",
                [target.to_str().ok_or("行情缓存路径编码错误")?],
            )
            .map_err(err)?;
    }
    let zip = presets::find(PACKAGE)?
        .ok_or("缺少行情对照 ZIP")?
        .archive()?;
    let package = widgets::stage_bytes(&store, zip)?;
    widgets::activate(&store, &package)?;
    let instance = widgets::create_instance_at(&store, PACKAGE, "panel")?;
    business::save_watchlist(&store, &instance, &SYMBOLS.map(str::to_owned))?;
    let desktop = if let Some(port) = c.market_recovery_proxy() {
        store.save_preference(
            "network",
            &json!({"mode":"http","host":"127.0.0.1","port":port}).to_string(),
        )?;
        let desktop = widgets::create_instance_at(&store, PACKAGE, "desktop")?;
        business::save_watchlist(&store, &desktop, &SYMBOLS.map(str::to_owned))?;
        widgets::set_instance_size(&store, &desktop, 430, 590)?;
        for id in [&instance, &desktop] {
            store.db.lock().map_err(err)?.execute(
                "UPDATE widget_instances SET settings=json_set(settings,'$.rangeHours',1) WHERE id=?1",
                [id],
            ).map_err(err)?;
        }
        Some(desktop)
    } else {
        None
    };
    store.save_panel_layout(
        &instance,
        crate::panel::Layout {
            x: 0.,
            y: 0.,
            width: 420.,
            height: 590.,
        },
    )?;
    store
        .db
        .lock()
        .map_err(err)?
        .execute(
            "UPDATE widget_instances SET storage=?1 WHERE id=?2",
            rusqlite::params![
                json!({"chartPeriod":if desktop.is_some() {"1m"} else {"5m"}}).to_string(),
                instance
            ],
        )
        .map_err(err)?;
    let mut alert = super::rule("隔离行情恢复到价");
    alert.threshold = "100".into();
    if c.panel_reuse().is_none() || c.market_view_fixture().is_some() {
        alert_store::save_rule(&store, &alert, None)?;
    }
    std::fs::write(
        c.root.join("seed.json"),
        json!({"instance":instance,"rule":alert.id,"desktop":desktop}).to_string(),
    )
    .map_err(err)
}

fn phase(label: &str, started: Instant, count: usize, missing_bar: Option<u64>) -> Value {
    let Ok(observed) = OBSERVED.lock() else {
        return Value::Null;
    };
    let mut fresh = None;
    let mut all_fresh = None;
    let mut offline_quotes = 0;
    let mut first = None;
    let mut complete = None;
    let mut repaired = None;
    let mut symbols = HashSet::new();
    let mut filled = HashMap::new();
    let mut bootstrap = None;
    let mut painted = None;
    let (mut directory_rows, mut directory_bytes, mut directory_requests) = (0, 0, 0);
    let (mut quote_messages, mut quote_bytes) = (0, 0);
    let (mut first_session, mut session_opens) = (None, 0);
    let mut detail_webview_ready = None;
    let mut detail_snapshot = None;
    for sample in observed
        .iter()
        .filter(|sample| sample.label == label && sample.at >= started)
    {
        let ms = sample.at.duration_since(started).as_millis();
        if sample.quotes > 0 {
            fresh.get_or_insert(ms);
        }
        if sample.quotes >= count {
            all_fresh.get_or_insert(ms);
        }
        offline_quotes = offline_quotes.max(sample.offline_quotes);
        if sample.painted {
            painted.get_or_insert(ms);
        }
        if sample.session_opened {
            first_session.get_or_insert(ms);
            session_opens += 1;
        }
        if sample.detail_webview_ready {
            detail_webview_ready.get_or_insert(ms);
        }
        if let Some(bytes) = sample.detail_snapshot_bytes {
            detail_snapshot.get_or_insert_with(|| json!({"ms":ms,"jsonBytes":bytes}));
        }
        if let Some((rows, bytes, request)) = sample.directory {
            directory_rows = directory_rows.max(rows);
            directory_bytes += bytes;
            directory_requests += usize::from(request);
        }
        if let Some(bytes) = sample.quote_bytes {
            quote_messages += 1;
            quote_bytes += bytes;
        }
        if let Some(mut first_payload) = sample.bootstrap.clone() {
            first_payload["deliveredMs"] = json!(ms);
            bootstrap.get_or_insert(first_payload);
        }
        for (symbol, rows) in &sample.rows {
            if rows.len() >= 2 {
                symbols.insert(symbol);
                first.get_or_insert(ms);
            }
            if let Some(time) = missing_bar.filter(|time| rows.contains(time)) {
                filled.insert(symbol, time);
            }
        }
        if symbols.len() == count {
            complete.get_or_insert(ms);
        }
        if filled.len() == count {
            repaired.get_or_insert(ms);
        }
    }
    let (refreshes, native): (Vec<_>, Vec<_>) = NATIVE_FRAMES.lock().ok().map(|frames| {
        frames.iter().filter(|frame| frame.label == label && frame.at >= started)
            .map(|frame| (frame.refresh, json!({"instance":frame.instance,"paintedMs":frame.at.duration_since(started).as_millis(),"paintedUtcMs":frame.utc_ms,"visibleAtPaint":frame.visible_at_paint,"quotes":frame.quotes,"charts":frame.charts,"thread":frame.thread})))
            .partition::<Vec<_>, _>(|(refresh, _)| *refresh)
    }).unwrap_or_default();
    let native = native
        .into_iter()
        .map(|(_, frame)| frame)
        .collect::<Vec<_>>();
    let refreshes = refreshes
        .into_iter()
        .map(|(_, frame)| frame)
        .collect::<Vec<_>>();
    json!({"firstFreshQuoteMs":fresh,"allFreshQuotesMs":all_fresh,"offlineQuotes":offline_quotes,"firstCandlesMs":first,"allCandlesMs":complete,"repairedMs":repaired,"bootstrap":bootstrap,"nativeFrame":native.first(),"nativeFrames":native,"nativeRefreshes":refreshes,"componentPaintedMs":painted,
        "directory":{"largestResponseRows":directory_rows,"bytes":directory_bytes,"requests":directory_requests},
        "quoteDelivery":{"messages":quote_messages,"jsonBytes":quote_bytes},
        "sessionOpens":session_opens,"firstSessionOpenedMs":first_session,
        "detailWebviewReadyMs":detail_webview_ready,"detailSnapshot":detail_snapshot})
}

async fn panel(app: &AppHandle) -> AppResult<Value> {
    let started = Instant::now();
    let handle = app.clone();
    let open =
        tokio::spawn(async move { window(&handle, |app| windows::show_panel(app, false)).await });
    until(
        || {
            Ok(app
                .get_webview_window("panel")
                .is_some_and(|w| w.is_visible().unwrap_or(false)))
        },
        12,
    )
    .await?;
    let visible = started.elapsed().as_millis();
    open.await.map_err(err)??;
    until(
        || {
            let result = phase("panel", started, 4, None);
            Ok(!result["firstFreshQuoteMs"].is_null() && !result["allCandlesMs"].is_null())
        },
        15,
    )
    .await?;
    let mut result = phase("panel", started, 4, None);
    result["windowVisibleMs"] = json!(visible);
    Ok(result)
}

async fn live_panel(app: &AppHandle, instance: &str) -> AppResult<Value> {
    let native_entry = app
        .state::<Core>()
        .integration
        .as_ref()
        .is_some_and(Config::market_native_entry);
    let started = Instant::now();
    let handle = app.clone();
    let opening = tokio::spawn(async move {
        if native_entry {
            let raw = crate::desktop_edge::handle().ok_or("缺少原生侧边入口")?;
            use windows_sys::Win32::UI::WindowsAndMessaging::{PostMessageW, BM_CLICK};
            let hits = handle.state::<Core>().edge_hits.load(Ordering::Relaxed);
            if unsafe { PostMessageW(raw as _, BM_CLICK, 0, 0) } == 0 {
                return Err("无法向原生侧边入口发送点击".into());
            }
            until(
                || Ok(handle.state::<Core>().edge_hits.load(Ordering::Relaxed) > hits),
                12,
            )
            .await
        } else {
            window(&handle, |app| windows::show_panel(app, false)).await
        }
    });
    let visible = loop {
        if app
            .get_webview_window("panel")
            .is_some_and(|w| w.is_visible().unwrap_or(false))
        {
            break started.elapsed().as_millis();
        }
        if started.elapsed() >= Duration::from_secs(12) {
            return Err("12 秒内未观察到面板可见".into());
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    };
    opening.await.map_err(err)??;
    until(
        || {
            let result = phase("panel", started, 4, None);
            Ok(!result["firstFreshQuoteMs"].is_null()
                && !result["allCandlesMs"].is_null()
                && !result["componentPaintedMs"].is_null()
                && result["directory"]["requests"].as_u64().unwrap_or(0) > 0)
        },
        35,
    )
    .await
    .map_err(|error| {
        let feed = app
            .state::<Core>()
            .business
            .feed
            .snapshot()
            .unwrap_or(Value::Null);
        format!(
            "{error}；币安状态 {}，{}；已收到 {}",
            feed["status"],
            feed["error"],
            phase("panel", started, 4, None)
        )
    })?;
    let mut result = phase("panel", started, 4, None);
    result["windowVisibleMs"] = json!(visible);
    result["widgetReadyMs"] = json!(app
        .state::<Core>()
        .visibility
        .lock()
        .map_err(err)?
        .ready
        .get(&format!("panel/{instance}"))
        .and_then(|ready| ready.checked_duration_since(started))
        .map(|elapsed| elapsed.as_millis()));
    let (mut open_phases, webview_ready) = PANEL_OPEN
        .lock()
        .map_err(err)?
        .take()
        .ok_or("缺少原生开栏分段数据")?;
    open_phases["webviewReadyMs"] =
        json!(webview_ready.saturating_duration_since(started).as_millis());
    result["openPhases"] = open_phases;
    result["browserProcessId"] = json!(
        super::panel_browser_process_id(app.get_webview_window("panel").ok_or("面板已关闭")?,)
            .await?
    );
    Ok(result)
}

async fn empty_shell(app: &AppHandle) -> AppResult<bool> {
    let Some(panel) = app.get_webview_window("panel") else {
        return Ok(false);
    };
    let (send, mut result) = tokio::sync::mpsc::channel(1);
    panel
        .eval_with_callback("document.querySelectorAll('iframe').length", move |value| {
            let _ = send.try_send(value);
        })
        .map_err(err)?;
    Ok(tokio::time::timeout(Duration::from_secs(2), result.recv())
        .await
        .map_err(err)?
        .as_deref()
        == Some("0"))
}

async fn view_response(window: &tauri::WebviewWindow, script: &str) -> AppResult<String> {
    let (send, mut result) = tokio::sync::mpsc::channel(1);
    window
        .eval_with_callback(script, move |value| {
            let _ = send.try_send(value);
        })
        .map_err(err)?;
    tokio::time::timeout(Duration::from_secs(2), result.recv())
        .await
        .map_err(err)?
        .ok_or_else(|| "没有收到窗口页面状态".into())
}

async fn component_frame_url(window: &tauri::WebviewWindow) -> AppResult<Option<url::Url>> {
    let response = view_response(window, "document.querySelector('iframe')?.src ?? null").await?;
    serde_json::from_str::<Option<String>>(&response)
        .map_err(err)?
        .map(|value| url::Url::parse(&value).map_err(err))
        .transpose()
}

fn component_entry(address: &url::Url) -> Option<&str> {
    address.path_segments()?.next_back()
}

#[derive(serde::Serialize)]
#[serde(rename_all = "camelCase")]
struct ViewMemory {
    host_private_bytes: u64,
    webview_private_bytes: u64,
    host_working_set_bytes: u64,
    webview_working_set_bytes: u64,
    webview_processes: usize,
}

impl ViewMemory {
    fn total(&self) -> u64 {
        self.host_private_bytes + self.webview_private_bytes
    }
}

async fn panel_memory_target(app: &AppHandle) -> AppResult<i32> {
    use ::windows::core::Interface;
    use webview2_com::Microsoft::Web::WebView2::Win32::{
        ICoreWebView2_19, COREWEBVIEW2_MEMORY_USAGE_TARGET_LEVEL,
    };
    let window = app.get_webview_window("panel").ok_or("面板已关闭")?;
    let (send, receive) = tokio::sync::oneshot::channel();
    window
        .with_webview(move |platform| {
            let read = || -> ::windows::core::Result<i32> {
                let mut level = COREWEBVIEW2_MEMORY_USAGE_TARGET_LEVEL::default();
                unsafe {
                    platform
                        .controller()
                        .CoreWebView2()?
                        .cast::<ICoreWebView2_19>()?
                        .MemoryUsageTargetLevel(&mut level)?;
                }
                Ok(level.0)
            };
            let _ = send.send(read().map_err(err));
        })
        .map_err(err)?;
    tokio::time::timeout(Duration::from_secs(2), receive)
        .await
        .map_err(err)?
        .map_err(err)?
}

async fn browser_process_breakdown(window: &tauri::WebviewWindow) -> AppResult<Value> {
    use ::windows::core::Interface;
    use webview2_com::Microsoft::Web::WebView2::Win32::{
        ICoreWebView2Environment8, COREWEBVIEW2_PROCESS_KIND, COREWEBVIEW2_PROCESS_KIND_BROWSER,
        COREWEBVIEW2_PROCESS_KIND_GPU, COREWEBVIEW2_PROCESS_KIND_RENDERER,
        COREWEBVIEW2_PROCESS_KIND_UTILITY,
    };
    let (send, receive) = tokio::sync::oneshot::channel();
    window
        .with_webview(move |platform| {
            let read = || -> ::windows::core::Result<HashMap<i32, &'static str>> {
                unsafe {
                    let processes = platform
                        .environment()
                        .cast::<ICoreWebView2Environment8>()?
                        .GetProcessInfos()?;
                    let mut count = 0;
                    processes.Count(&mut count)?;
                    let mut kinds = HashMap::new();
                    for index in 0..count {
                        let process = processes.GetValueAtIndex(index)?;
                        let mut pid = 0;
                        let mut kind = COREWEBVIEW2_PROCESS_KIND::default();
                        process.ProcessId(&mut pid)?;
                        process.Kind(&mut kind)?;
                        kinds.insert(
                            pid,
                            match kind {
                                COREWEBVIEW2_PROCESS_KIND_BROWSER => "browser",
                                COREWEBVIEW2_PROCESS_KIND_GPU => "gpu",
                                COREWEBVIEW2_PROCESS_KIND_RENDERER => "renderer",
                                COREWEBVIEW2_PROCESS_KIND_UTILITY => "utility",
                                _ => "other",
                            },
                        );
                    }
                    Ok(kinds)
                }
            };
            let _ = send.send(read().map_err(err));
        })
        .map_err(err)?;
    let kinds = tokio::time::timeout(Duration::from_secs(2), receive)
        .await
        .map_err(err)?
        .map_err(err)??;
    let mut totals = std::collections::BTreeMap::<&str, (usize, u64)>::new();
    for process in crate::view_probe::processes(&mut Default::default())? {
        let pid = process["pid"].as_u64().ok_or("缺少浏览器进程号")?;
        let kind = if pid == u64::from(std::process::id()) {
            "host"
        } else {
            kinds.get(&(pid as i32)).copied().unwrap_or("unclassified")
        };
        let (count, bytes) = totals.entry(kind).or_default();
        *count += 1;
        *bytes += process["privateBytes"]
            .as_u64()
            .ok_or("缺少浏览器进程内存")?;
    }
    Ok(Value::Object(
        totals
            .into_iter()
            .map(|(kind, (count, bytes))| {
                (kind.into(), json!({"count":count,"privateBytes":bytes}))
            })
            .collect(),
    ))
}

async fn open_settings_for_residency(app: &AppHandle) -> AppResult<u32> {
    window(app, |app| windows::show(app, false)).await?;
    let settings = app.get_webview_window("main").ok_or("设置窗口未打开")?;
    let started = Instant::now();
    loop {
        let ready = view_response(
            &settings,
            "!!document.querySelector('#side-panel-toggle button:not(:disabled)')",
        )
        .await?;
        if ready == "true" {
            return super::panel_browser_process_id(settings).await;
        }
        if started.elapsed() >= Duration::from_secs(5) {
            return Err("设置窗口未加载组件侧栏入口".into());
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

async fn verify_settings_profile(
    app: &AppHandle,
    shared: bool,
    panel: tauri::WebviewWindow,
) -> AppResult<Value> {
    let settings = app.get_webview_window("main").ok_or("缺少设置窗口")?;
    let (settings, panel) = tokio::try_join!(
        recovery::browser_profile(settings),
        recovery::browser_profile(panel),
    )?;
    if settings["path"] == panel["path"] || (settings["name"] == "SoulDeskSettings") != shared {
        return Err("设置窗口与侧栏的配置文件隔离不符合预期".into());
    }
    recovery::check_browser_storage(
        app,
        "main",
        "(()=>{localStorage.setItem('souldesk-profile-test','settings');return true;})()",
    )
    .await?;
    recovery::check_browser_storage(app, "panel", "(()=>{if(localStorage.getItem('souldesk-profile-test')!==null)return false;localStorage.setItem('souldesk-profile-test','panel');return true;})()").await?;
    recovery::check_browser_storage(
        app,
        "main",
        "localStorage.getItem('souldesk-profile-test')==='settings'",
    )
    .await?;
    Ok(json!({"settings":settings,"panel":panel,"storageIsolated":true}))
}

async fn verify_rest_cache_lifetime(
    core: &Core,
    sweep: bool,
    memory: &mut impl FnMut() -> AppResult<ViewMemory>,
) -> AppResult<Value> {
    let charts = &core.business.charts;
    let before = json!({"cache":charts.isolated_rest_cache_usage().await,"memory":memory()?});
    let feed = &core.business.feed;
    let network = feed.desired.borrow().network.clone();
    let source = feed.source_now().ok_or("历史样本验收缺少交易所时间")?;
    let hour = 3_600_000;
    let boundary = source / hour * hour;
    let mut requests = Vec::new();
    for index in 0..10 {
        let interest = index >= 8;
        let (hours_back, limit) = if interest {
            (24 + (index - 8) * 120, 100)
        } else {
            (12 + index * 500, 499)
        };
        let request: crate::market_history::Request = serde_json::from_value(json!({
            "key":MarketKey::binance("BTCUSDT", PriceKind::Last),
            "interval":"1h","limit":limit,"endTime":boundary - hours_back * hour - 1,
        }))
        .map_err(err)?;
        requests.push(charts.get(request, &network, interest, &core.store, Some(source)));
    }
    let responses = futures_util::future::try_join_all(requests).await?;
    let mut queried = [0, 0];
    for (index, response) in responses.iter().enumerate() {
        queried[usize::from(index >= 8)] += response["rows"].as_array().map_or(0, Vec::len);
    }
    drop(responses);
    if queried != [8 * 499, 2 * 100] {
        return Err(format!("真实历史样本数量不匹配：{queried:?}"));
    }
    let populated_cache = charts.isolated_rest_cache_usage().await;
    if populated_cache["candleRows"].as_u64().unwrap_or(0) < queried[0] as u64
        || populated_cache["interestRows"].as_u64().unwrap_or(0) < queried[1] as u64
    {
        return Err("历史请求未填入预期的短时内存样本".into());
    }
    let populated = json!({"cache":populated_cache,"memory":memory()?});
    let finished = Instant::now();
    tokio::time::sleep_until((finished + Duration::from_secs(10)).into()).await;
    let ten_seconds = json!({
        "cache":charts.isolated_rest_cache_usage().await,"memory":memory()?,
    });
    tokio::time::sleep_until((finished + Duration::from_secs(32)).into()).await;
    let expired = charts.isolated_rest_cache_usage().await;
    let expected = if sweep {
        ten_seconds["cache"]["expiredCandleRows"] == 0
            && expired["expiredCandleRows"] == 0
            && expired["interestRows"] == 0
    } else {
        expired["expiredCandleRows"].as_u64().unwrap_or(0) >= queried[0] as u64
            && expired["expiredInterestRows"].as_u64().unwrap_or(0) >= queried[1] as u64
    };
    if !expected {
        return Err(format!("短时样本回收对照结果不符合预期：{expired}"));
    }
    Ok(json!({
        "sweep":sweep,"queriedRows":{"candles":queried[0],"interest":queried[1]},
        "before":before,"populated":populated,"tenSeconds":ten_seconds,
        "thirtyTwoSeconds":{"cache":expired,"memory":memory()?}
    }))
}

pub(super) async fn execute_live_residency(
    app: &AppHandle,
    c: &Config,
    report: &mut Value,
) -> AppResult<()> {
    let core = app.state::<Core>();
    let retained = c.panel_reuse().ok_or("缺少面板驻留对照模式")?;
    let native_frame = c.market_native_frame();
    let low_memory = c.market_panel_low_memory();
    let native_entry = c.market_native_entry();
    let seed: Value =
        serde_json::from_slice(&std::fs::read(c.root.join("seed.json")).map_err(err)?)
            .map_err(err)?;
    let instance = seed["instance"].as_str().ok_or("缺少行情组件实例")?;
    let keys = SYMBOLS.map(|symbol| MarketKey::binance(symbol, PriceKind::Last));
    let native_prices_ready = || -> AppResult<bool> {
        for key in &keys {
            if !core
                .business
                .feed
                .frame_quote(key)?
                .1
                .is_some_and(|(_, _, fresh)| fresh)
            {
                return Ok(false);
            }
        }
        Ok(true)
    };
    let mut observed_processes = std::collections::BTreeMap::new();
    let mut memory = || -> AppResult<ViewMemory> {
        let mut memory = ViewMemory {
            host_private_bytes: 0,
            webview_private_bytes: 0,
            host_working_set_bytes: 0,
            webview_working_set_bytes: 0,
            webview_processes: 0,
        };
        for process in crate::view_probe::processes(&mut observed_processes)? {
            let bytes = process["privateBytes"].as_u64().ok_or("缺少进程内存采样")?;
            let working = process["workingSetBytes"]
                .as_u64()
                .ok_or("缺少进程工作集采样")?;
            if process["pid"].as_u64() == Some(u64::from(std::process::id())) {
                memory.host_private_bytes = bytes;
                memory.host_working_set_bytes = working;
            } else {
                memory.webview_private_bytes += bytes;
                memory.webview_working_set_bytes += working;
                memory.webview_processes += 1;
            }
        }
        Ok(memory)
    };
    let sessions = || -> AppResult<usize> {
        Ok(core
            .sessions
            .0
            .lock()
            .map_err(err)?
            .values()
            .filter(|s| s.window == "panel")
            .count())
    };
    report["source"] =
        json!("真实币安 USDⓈ-M 永续公开 WebSocket 和 REST，四个标的、独立 WebView2 与数据目录");
    report["retained"] = json!(retained);
    report["lowMemoryTarget"] = json!(low_memory);
    report["nativeFrameEnabled"] = json!(native_frame);
    report["nativePollFirstQuote"] = json!(c.market_native_poll_first_quote());
    report["nativeLegacySlide"] = json!(c.market_panel_legacy_slide());
    report["nativeForceSlideClip"] = json!(c.market_panel_force_slide_clip());
    report["nativeSlideGeometryBaseline"] = json!(c.market_panel_slide_geometry_baseline());
    // 普通启动会先准备侧边入口。显式等待它，以同一口径对照浏览器进程和完整内存。
    let edge_pid = if native_entry {
        window(app, windows::restore).await?;
        if crate::desktop_edge::handle().is_none() || app.get_webview_window("edge").is_some() {
            return Err("原生挂件未独立启动".into());
        }
        None
    } else {
        window(app, |app| windows::edge_window(app).map(|_| ())).await?;
        Some(
            super::panel_browser_process_id(
                app.get_webview_window("edge").ok_or("缺少侧边入口窗口")?,
            )
            .await?,
        )
    };
    let shares_browser = c.market_panel_shared_browser();
    let settings_browser = if let Some(shared) = c.market_settings_browser() {
        let pid = open_settings_for_residency(app).await?;
        report["settingsBrowser"] = json!({"shared":shared,"pid":pid,"beforePanel":memory()?});
        Some((shared, pid))
    } else {
        None
    };
    let check_browser = |sample: &Value| -> AppResult<()> {
        if edge_pid.is_some_and(|pid| (sample["browserProcessId"] == pid) != shares_browser) {
            return Err("面板浏览器进程与侧边入口的复用状态不符".into());
        }
        if let Some((shared, pid)) = settings_browser {
            let expect_shared = shared && app.get_webview_window("main").is_some();
            if (sample["browserProcessId"] == pid) != expect_shared {
                return Err("侧栏和设置窗口的浏览器进程归属不符合对照条件".into());
            }
        }
        Ok(())
    };
    report["edgeBrowserProcessId"] = json!(edge_pid);
    report["nativeEdge"] = json!(native_entry);
    report["coldPanel"] = live_panel(app, instance).await?;
    check_browser(&report["coldPanel"])?;
    let panel = app.get_webview_window("panel").ok_or("面板未打开")?;
    let panel_source = component_frame_url(&panel)
        .await?
        .ok_or("侧栏组件页未加载")?;
    let panel_host = panel.url().map_err(err)?;
    report["coldPanel"]["componentEntry"] = json!(component_entry(&panel_source));
    report["coldPanel"]["hostEntry"] = json!(component_entry(&panel_host));
    report["coldPanel"]["memory"] = json!(memory()?);
    report["coldPanel"]["processBreakdown"] = browser_process_breakdown(&panel)
        .await
        .unwrap_or_else(|error| json!({"error":error}));
    if let Some((shared, _)) = settings_browser {
        report["settingsBrowser"]["profiles"] = verify_settings_profile(app, shared, panel).await?;
    } else {
        drop(panel);
    }
    let mut rounds = Vec::new();
    for index in 0..3 {
        let previous = app.get_webview_window("panel").ok_or("面板未打开")?;
        let previous_hwnd = crate::desktop_native::handle(&previous)?;
        drop(previous);
        let opened_memory = memory()?;
        let closing_at = Instant::now();
        window(app, windows::collapse).await?;
        let hidden_at = Instant::now();
        tokio::time::sleep(Duration::from_millis(1200)).await;
        let hidden_memory = memory()?;
        let sampled_ms = hidden_at.elapsed().as_millis();
        let closed = windows::open_panel_window(app).is_none() && sessions()? == 0;
        let detached = if retained {
            empty_shell(app).await?
        } else {
            app.get_webview_window("panel").is_none()
        };
        if !closed || !detached {
            return Err(format!(
                "收起后会话或 iframe 未回收（逻辑关闭 {closed}，组件卸载 {detached}）"
            ));
        }
        // 先保留固定采样点，再单独跟踪异常进程。后续归零不覆盖原断言。
        if c.market_hidden_panel_compare() == Some(true) && hidden_memory.webview_processes > 0 {
            let mut tail = Vec::new();
            while hidden_at.elapsed() < Duration::from_secs(5) {
                tokio::time::sleep(Duration::from_millis(150)).await;
                let sample = memory()?;
                tail.push(json!({"afterCloseMs":hidden_at.elapsed().as_millis(),"memory":sample}));
                if sample.webview_processes == 0 {
                    break;
                }
            }
            report["closeAnomaly"] = json!({"round":index+1,"sampledMs":sampled_ms,
                "hiddenMemory":hidden_memory,"closedSessions":sessions()?,"followUp":tail});
            super::save(c, report)?;
            return Err("关栏 1.2 秒仍有 WebView2，已单独记录后续释放情况".into());
        }
        if low_memory && panel_memory_target(app).await? != 1 {
            return Err("关栏后 WebView2 未进入低内存目标".into());
        }
        if let Some((_, pid)) = settings_browser {
            let settings = app.get_webview_window("main").ok_or("关栏时误关设置窗口")?;
            if super::panel_browser_process_id(settings).await? != pid {
                return Err("关栏时设置窗口的浏览器进程意外重启".into());
            }
        }
        if index == 0 {
            // 仅在隔离库启用一个已到价的单次规则，确认零面板会话期间仍评估真实报价。
            let mut alert = super::rule("收起侧栏时的真实币安标记价验收");
            alert.threshold = "0.00000001".into();
            alert_store::save_rule(&core.store, &alert, None)?;
            let alert_wait = if c.market_startup_catalog().is_some() {
                12
            } else {
                4
            };
            until(|| Ok(events(app, &alert.id)? == 1), alert_wait).await?;
            if sessions()? != 0 {
                return Err("价格警报验证期间侧栏会话重新出现".into());
            }
            report["alertWhileClosed"] = json!({"events":1,"panelSessions":0,"market":"usd_m","symbol":"BTCUSDT","priceKind":"mark"});
        }
        if native_frame {
            until(&native_prices_ready, 12)
                .await
                .map_err(|error| format!("热重开前四个标的的实时成交价未齐：{error}"))?;
        }
        let hidden_ms = hidden_at.elapsed().as_millis();
        let mut reopened = live_panel(app, instance).await?;
        check_browser(&reopened)?;
        if native_frame
            && !retained
            && (reopened["nativeFrame"]["quotes"] != 4
                || reopened["nativeFrame"]["charts"] != 4
                || reopened["nativeFrame"]["visibleAtPaint"] != false
                || reopened["nativeFrame"]["paintedMs"].as_u64()
                    >= reopened["windowVisibleMs"].as_u64())
        {
            return Err(format!(
                "侧栏原生行情未在窗口显示前完成隐藏预绘：{reopened}"
            ));
        }
        let same_hwnd = app
            .get_webview_window("panel")
            .and_then(|panel| crate::desktop_native::handle(&panel).ok())
            == Some(previous_hwnd);
        if reopened["openPhases"]["reusedWebView"] != retained || (retained && !same_hwnd) {
            return Err("短时重开未走预期的 WebView 生命周期".into());
        }
        if low_memory && panel_memory_target(app).await? != 0 {
            return Err("侧栏重开后 WebView2 未恢复正常内存目标".into());
        }
        reopened["hiddenBeforeReopenMs"] = json!(hidden_ms);
        reopened["closeActionMs"] = json!(hidden_at.duration_since(closing_at).as_millis());
        reopened["openPrivateBytes"] = json!(opened_memory.total());
        reopened["hiddenPrivateBytes"] = json!(hidden_memory.total());
        reopened["memory"] = json!(memory()?);
        reopened["hiddenMemory"] = json!(hidden_memory);
        reopened["hiddenSampleMs"] = json!(sampled_ms);
        reopened["closedSessions"] = json!(0);
        rounds.push(reopened);
        report["reopens"] = json!(rounds);
        super::save(c, report)?;
    }
    window(app, windows::collapse).await?;
    if settings_browser.is_some() {
        window(app, |app| {
            windows::release(app, "main")?;
            windows::destroy_window(app, "main")
        })
        .await?;
    }
    let closed = Instant::now();
    tokio::time::sleep(windows::PANEL_RETAIN_TIME - Duration::from_secs(1)).await;
    if app.get_webview_window("panel").is_some() != retained || sessions()? != 0 {
        return Err("驻留窗提前销毁或收起后仍存在会话".into());
    }
    tokio::time::sleep_until(
        (closed + windows::PANEL_RETAIN_TIME + Duration::from_millis(400)).into(),
    )
    .await;
    until(|| Ok(app.get_webview_window("panel").is_none()), 3).await?;
    report["afterExpiry"] = json!({
        "observedMs":closed.elapsed().as_millis(),"privateBytes":memory()?.total(),
        "panelDestroyed":true,"panelSessions":sessions()?,
    });
    let mut samples = Vec::new();
    for delay in [3, 7] {
        tokio::time::sleep_until(
            (closed + windows::PANEL_RETAIN_TIME + Duration::from_secs(delay)).into(),
        )
        .await;
        samples.push(
            json!({"observedMs":closed.elapsed().as_millis(),"privateBytes":memory()?.total()}),
        );
    }
    report["memoryAfterExpiry"] = json!(samples);
    if let Some(sweep) = c.market_rest_cache_sweep() {
        report["restCacheLifetime"] = verify_rest_cache_lifetime(&core, sweep, &mut memory).await?;
    }
    if native_entry {
        let processes = crate::view_probe::processes(&mut observed_processes)?;
        if processes.iter().any(|item| {
            item["name"]
                .as_str()
                .is_some_and(|name| name.eq_ignore_ascii_case("msedgewebview2.exe"))
        }) {
            return Err("原生入口独立显示时仍有浏览器进程".into());
        }
        report["nativeEntryIdleBrowserProcesses"] = json!(0);
        let render_threads = crate::market_frame::active_threads();
        if render_threads != 0 {
            return Err("侧栏收起后仍有原生行情绘制线程".into());
        }
        report["nativeIdleRenderThreads"] = json!(render_threads);
    }
    // 等原生窗口和组件会话全销毁后再开栏，验证首批数据来自持续工作的宿主。
    if native_frame {
        until(&native_prices_ready, 12)
            .await
            .map_err(|error| format!("长时间收起后四个标的的实时成交价未齐：{error}"))?;
    }
    let reopened = live_panel(app, instance).await?;
    check_browser(&reopened)?;
    let first = &reopened["bootstrap"];
    if first["freshQuotes"] != 4 || first["readySeries"] != 4 || first["streamingSeries"] != 4 {
        return Err(format!("长期收起后首批行情未齐：{first}"));
    }
    report["reopenAfterExpiry"] = reopened;
    let label = format!("float-{instance}");
    let started = Instant::now();
    let target = instance.to_owned();
    window(app, move |app| windows::move_to(app, &target, "desktop")).await?;
    until(
        || {
            let desktop = phase(&label, started, 4, None);
            Ok(!desktop["bootstrap"].is_null() && !desktop["componentPaintedMs"].is_null())
        },
        5,
    )
    .await?;
    let desktop = phase(&label, started, 4, None);
    if desktop["bootstrap"]["freshQuotes"] != 4 || desktop["bootstrap"]["readySeries"] != 4 {
        return Err(format!("桌面组件首批行情未齐：{desktop}"));
    }
    report["desktop"] = desktop;
    let desktop = app.get_webview_window(&label).ok_or("桌面未打开")?;
    let desktop_source = component_frame_url(&desktop)
        .await?
        .ok_or("桌面组件页未加载")?;
    if component_entry(&desktop_source) != component_entry(&panel_source) {
        return Err("桌面与侧栏的自选入口不一致".into());
    }
    report["desktop"]["componentEntry"] = json!(component_entry(&desktop_source));
    report["desktop"]["hostEntry"] = json!(component_entry(&desktop.url().map_err(err)?));
    let management = core.store.snapshot()?;
    let card = core.store.presentation_snapshot(Some(instance))?;
    if card["instances"].as_array().map(Vec::len) != Some(1)
        || card["instances"][0]["id"] != instance
        || card["instances"][0].get("settings").is_some()
    {
        return Err("桌面展示快照带入了其他实例或组件设置".into());
    }
    report["desktopSnapshotBytes"] = json!({
        "storeBeforeFiltering":serde_json::to_vec(&management).map_err(err)?.len(),
        "displayProjection":serde_json::to_vec(&card).map_err(err)?.len(),
    });
    if native_frame
        && (report["desktop"]["nativeFrame"]["charts"] != 4
            || report["desktop"]["nativeFrame"]["paintedMs"].as_u64()
                >= report["desktop"]["componentPaintedMs"].as_u64())
    {
        return Err("桌面缺少实际先行绘制或后续组件交接".into());
    }
    let spot_catalog_size =
        || -> AppResult<usize> { Ok(core.business.spot.state.lock().map_err(err)?.catalog.len()) };
    report["spotCatalogBeforeQuery"] = json!(spot_catalog_size()?);
    report["instrumentSearch"] = verify_instrument_queries(app, &label).await?;
    report["spotCatalogSymbols"] = json!(spot_catalog_size()?);
    if native_frame {
        report["multipleCards"] = verify_multiple_previews(app, retained).await?;
    }
    if native_entry {
        window(app, verify_native_entry_views).await?;
        report["nativeEntryLifecycle"] =
            json!({"styles":8,"hideAllDestroys":true,"restoreCreates":true});
    }
    let shortcut = c.market_hidden_panel_compare();
    if let Some(batch) = c
        .market_desktop_restore_compare()
        .or(shortcut.map(|_| true))
    {
        until(native_prices_ready, 10).await?;
        report["desktopRestore"] =
            verify_saved_desktop_restore(app, instance, batch, shortcut).await?;
    }
    report["status"] = json!("passed");
    super::save(c, report)?;
    window(app, windows::quit).await
}

async fn verify_saved_desktop_restore(
    app: &AppHandle,
    existing: &str,
    batch: bool,
    shortcut: Option<bool>,
) -> AppResult<Value> {
    window(app, windows::hide_all).await?;
    let store = &app.state::<Core>().store;
    let second = widgets::create_instance_at(store, PACKAGE, "desktop")?;
    business::save_watchlist(store, &second, &SYMBOLS.map(str::to_owned))?;
    let monitor = app.primary_monitor().map_err(err)?.ok_or("缺少主显示器")?;
    let area = monitor.work_area();
    let scale = monitor.scale_factor();
    let width = (f64::from(area.size.width) / scale / 2.0 - 40.0).min(380.0);
    if width < 280.0 || f64::from(area.size.height) / scale < 352.0 {
        return Err("显示区域无法并排验证两张桌面行情卡片".into());
    }
    let labels = [existing, &second].map(|id| format!("float-{id}"));
    for (index, label) in labels.iter().enumerate() {
        store.save_window_layout(
            label,
            &json!({
                "x": f64::from(area.position.x) / scale + 16.0 + index as f64 * (width + 20.0),
                "y": f64::from(area.position.y) / scale + 16.0,
                "width": width, "height": 320.0, "scale": scale, "pinned": false,
            }),
        )?;
    }
    tokio::time::sleep(Duration::from_millis(1200)).await;
    if !windows::hidden(app)?
        || app.get_webview_window("panel").is_some()
        || labels
            .iter()
            .any(|label| app.get_webview_window(label).is_some())
    {
        return Err("桌面恢复前仍持有桌面视图".into());
    }
    let started = Instant::now();
    if shortcut.is_some() {
        window(app, windows::toggle_locked_panel).await?;
    } else {
        window(app, windows::restore).await?;
    }
    let restore_ms = started.elapsed().as_millis();
    until(
        || {
            Ok(labels
                .iter()
                .all(|label| !phase(label, started, 4, None)["componentPaintedMs"].is_null()))
        },
        6,
    )
    .await?;
    let mut cards = Vec::new();
    for label in &labels {
        let sample = phase(label, started, 4, None);
        let frame = &sample["nativeFrame"];
        if frame["charts"] != 4
            || frame["quotes"] != 4
            || !app
                .get_webview_window(label)
                .is_some_and(|w| w.is_visible().unwrap_or(false))
        {
            return Err(format!("恢复桌面时缺少四价四图或组件未交接：{sample}"));
        }
        cards.push(json!({
            "nativePaintedMs":frame["paintedMs"], "renderThread":frame["thread"],
            "sessionMs":sample["firstSessionOpenedMs"], "componentPaintedMs":sample["componentPaintedMs"]
        }));
    }
    cards.sort_by_key(|card| card["sessionMs"].as_u64());
    let first_session = cards[0]["sessionMs"].as_u64().ok_or("缺少首次桌面会话")?;
    let latest_native = cards
        .iter()
        .filter_map(|card| card["nativePaintedMs"].as_u64())
        .max()
        .ok_or("缺少桌面行情首帧")?;
    if batch != (latest_native < first_session)
        || (batch && cards[0]["renderThread"] != cards[1]["renderThread"])
    {
        return Err(format!("桌面行情预览的恢复顺序不符：{cards:?}"));
    }
    let panel = if let Some(early) = shortcut {
        let sample = phase("panel", started, 4, None);
        let frames = sample["nativeFrames"].as_array().ok_or("缺少侧栏原生帧")?;
        let keys = frames
            .iter()
            .filter_map(|frame| frame["instance"].as_str())
            .map(|id| format!("panel/{id}"))
            .collect::<HashSet<_>>();
        let core = app.state::<Core>();
        if frames.len() != 2
            || keys.len() != 2
            || frames
                .iter()
                .any(|frame| frame["quotes"] != 2 || frame["charts"] != 2)
        {
            return Err(format!(
                "快捷键恢复的两张侧栏卡片未显示四价四图：{frames:?}"
            ));
        }
        let latest_frame = frames
            .iter()
            .filter_map(|f| f["paintedMs"].as_u64())
            .max()
            .ok_or("缺少侧栏首帧时间")?;
        let painted = || -> AppResult<Vec<u128>> {
            let state = core.visibility.lock().map_err(err)?;
            Ok(keys
                .iter()
                .filter_map(|key| state.market_frames.get(key))
                .filter_map(|at| at.checked_duration_since(started))
                .map(|duration| duration.as_millis())
                .collect())
        };
        until(|| Ok(painted()?.len() == keys.len()), 6).await?;
        let last_paint = painted()?.into_iter().max().ok_or("缺少侧栏网页绘制时间")?;
        let last_desktop = cards
            .iter()
            .filter_map(|card| card["componentPaintedMs"].as_u64())
            .max()
            .ok_or("缺少桌面网页绘制时间")?;
        let window = windows::open_panel_window(app).ok_or("快捷键未展开侧栏")?;
        let locked = core.visibility.lock().map_err(err)?.panel_locked;
        if !window.is_visible().map_err(err)?
            || !locked
            || !crate::desktop_native::panel_is_topmost(&window)?
            || windows::hidden(app)?
            || (early && latest_frame >= first_session)
            || (!early && latest_frame <= last_desktop)
            || core
                .sessions
                .0
                .lock()
                .map_err(err)?
                .values()
                .filter(|s| s.window == "panel")
                .count()
                != 2
        {
            return Err(format!(
                "快捷键恢复的窗口、会话或绘制顺序异常：{frames:?}，{cards:?}"
            ));
        }
        json!({"early":early, "frames":frames, "latestNativeMs":latest_frame,
            "latestComponentPaintedMs":last_paint, "locked":true, "sessions":2})
    } else {
        if windows::open_panel_window(app).is_some() {
            return Err("普通恢复意外展开了侧栏".into());
        }
        Value::Null
    };
    until(|| Ok(crate::market_frame::active_threads() == 0), 2).await?;
    Ok(json!({
        "batch":batch,"latestNativeMs":latest_native,"firstSessionMs":first_session,
        "restoreActionMs":restore_ms,"cards":cards,"nativeThreadsAfterHandoff":0,"panel":panel
    }))
}

fn verify_native_entry_views(app: &AppHandle) -> AppResult<()> {
    use crate::panel::{EdgeStyle, Preferences};
    use windows_sys::Win32::{
        Foundation::RECT,
        UI::{
            HiDpi::GetDpiForWindow,
            WindowsAndMessaging::{GetWindowRect, IsWindowVisible},
        },
    };
    let original: Preferences =
        serde_json::from_value(windows::panel_preferences(app)?).map_err(err)?;
    let raw = crate::desktop_edge::handle().ok_or("找不到待验的原生挂件")?;
    for style in [
        EdgeStyle::Classic,
        EdgeStyle::Frost,
        EdgeStyle::Glow,
        EdgeStyle::Paw,
        EdgeStyle::Rocket,
        EdgeStyle::Basketball,
        EdgeStyle::Jordan,
        EdgeStyle::Shinobu,
    ] {
        let mut settings = original.clone();
        settings.edge_style = style;
        windows::save_panel_settings(app, settings)?;
        let mut bounds = RECT::default();
        let (width, height) = style.size();
        let dpi = f64::from(unsafe { GetDpiForWindow(raw as _) }) / 96.;
        if unsafe { GetWindowRect(raw as _, &mut bounds) } == 0
            || bounds.right - bounds.left != (width * dpi).round() as i32
            || bounds.bottom - bounds.top != (height * dpi).round() as i32
            || app.get_webview_window("edge").is_some()
        {
            return Err(format!("原生挂件 {style:?} 没有保持样式尺寸"));
        }
    }
    windows::save_panel_settings(app, original)?;
    windows::hide_all(app)?;
    if crate::desktop_edge::handle().is_some() {
        return Err("隐藏全部后仍有原生侧边入口".into());
    }
    windows::restore(app)?;
    let restored = crate::desktop_edge::handle().ok_or("恢复时未重建原生侧边入口")?;
    if unsafe { IsWindowVisible(restored as _) } == 0 {
        return Err("恢复后的原生侧边入口不可见".into());
    }
    Ok(())
}

async fn verify_instrument_queries(app: &AppHandle, window: &str) -> AppResult<Value> {
    let core = app.state::<Core>();
    let token = core
        .sessions
        .0
        .lock()
        .map_err(err)?
        .iter()
        .find(|(_, session)| session.window == window && session.preview.is_none())
        .map(|(token, _)| token.clone())
        .ok_or("缺少行情目录查询的展示会话")?;
    let spot = MarketKey::spot("BTCUSDT");
    let perpetual = MarketKey::binance("BTCUSDT", PriceKind::Last);
    business::gateway(
        app,
        window,
        &token,
        "market.searchInstruments",
        json!({"query":"BTCUSDT","market":"spot"}),
    )
    .await?;
    until(
        || {
            Ok(!core
                .business
                .spot
                .state
                .lock()
                .map_err(err)?
                .catalog
                .is_empty())
        },
        12,
    )
    .await
    .map_err(|error| format!("未按查询恢复币安现货交易目录：{error}"))?;
    let scoped = business::gateway(
        app,
        window,
        &token,
        "market.instruments",
        json!({"keys":[spot,perpetual],"knownVersion":null}),
    )
    .await?;
    let exact = business::gateway(
        app,
        window,
        &token,
        "market.searchInstruments",
        json!({"query":"btc/usdt","market":"spot"}),
    )
    .await?;
    let both = business::gateway(
        app,
        window,
        &token,
        "market.searchInstruments",
        json!({"query":"BTCUSDT"}),
    )
    .await?;
    let excluded = business::gateway(
        app,
        window,
        &token,
        "market.searchInstruments",
        json!({"query":"BTCUSDT","market":"spot","exclude":[spot]}),
    )
    .await?;
    let limited = business::gateway(
        app,
        window,
        &token,
        "market.searchInstruments",
        json!({"query":""}),
    )
    .await?;
    let count = limited["items"].as_array().map_or(0, Vec::len);
    if scoped["items"].as_array().map_or(0, Vec::len) != 2
        || scoped["items"][0]["market"] != "spot"
        || scoped["items"][1]["market"] != "usd_m"
        || exact["ready"] != true
        || exact["items"][0]["symbol"] != "BTCUSDT"
        || exact["items"][0]["market"] != "spot"
        || both["items"][0]["market"] != "usd_m"
        || both["items"][1]["market"] != "spot"
        || excluded["items"]
            .as_array()
            .is_none_or(|items| items.iter().any(|entry| entry["symbol"] == "BTCUSDT"))
        || count != 100
    {
        return Err("交易目录按标的读取、市场筛选、排除或结果上限验收失败".into());
    }
    Ok(
        json!({"exactSpotSymbol":exact["items"][0]["symbol"],"spotAndPerpetualRows":2,"sameSymbolOrder":[both["items"][0]["market"],both["items"][1]["market"]],"excludedCurrentSelection":true,"searchRows":count}),
    )
}

async fn verify_multiple_previews(app: &AppHandle, retained: bool) -> AppResult<Value> {
    window(app, |app| {
        windows::collapse(app)?;
        windows::release(app, "panel")?;
        windows::destroy_window(app, "panel")
    })
    .await?;
    let core = app.state::<Core>();
    let mut cards = Vec::new();
    for (index, symbols) in SYMBOLS.chunks_exact(2).enumerate() {
        let instance = widgets::create_instance_at(&core.store, PACKAGE, "panel")?;
        business::save_watchlist(
            &core.store,
            &instance,
            &symbols
                .iter()
                .map(|symbol| (*symbol).to_owned())
                .collect::<Vec<_>>(),
        )?;
        core.store.save_panel_layout(
            &instance,
            crate::panel::Layout {
                x: 0.,
                y: (index as f64) * 272.,
                width: 390.,
                height: 260.,
            },
        )?;
        cards.push(instance);
    }
    let start = Instant::now();
    window(app, |app| windows::show_panel(app, false)).await?;
    let keys = cards
        .iter()
        .map(|id| format!("panel/{id}"))
        .collect::<Vec<_>>();
    let read_state = || -> AppResult<(Vec<u128>, usize)> {
        let state = core.visibility.lock().map_err(err)?;
        let painted = keys
            .iter()
            .filter_map(|key| state.market_frames.get(key))
            .map(|at| at.saturating_duration_since(start).as_millis())
            .collect();
        let pending = keys
            .iter()
            .filter(|key| state.market_previews.contains_key(*key))
            .count();
        Ok((painted, pending))
    };
    let (_, pending_when_open_returned) = read_state()?;
    until(
        || {
            let (painted, pending) = read_state()?;
            Ok(painted.len() == cards.len() && pending == 0)
        },
        6,
    )
    .await?;
    let (painted, _) = read_state()?;
    let result = phase("panel", start, 4, None);
    let frames = result["nativeFrames"]
        .as_array()
        .ok_or("缺少同屏行情首帧")?;
    let threads = frames
        .iter()
        .filter_map(|frame| frame["thread"].as_u64())
        .collect::<HashSet<_>>();
    if frames.len() != cards.len()
        || threads.len() != 1
        || !cards.iter().zip(&painted).all(|(id, painted)| {
            frames.iter().any(|frame| {
                frame["instance"] == *id
                    && frame["visibleAtPaint"] == false
                    && frame["quotes"] == 2
                    && frame["charts"] == 2
                    && frame["paintedMs"]
                        .as_u64()
                        .is_some_and(|at| u128::from(at) < *painted)
            })
        })
    {
        return Err(format!("同屏行情未逐卡完成绘制交接：{result}"));
    }
    window(app, windows::collapse).await?;
    if read_state()?.1 != 0 {
        return Err("收起同屏行情后仍有临时首帧窗口".into());
    }
    let (send, closed) = tokio::sync::oneshot::channel();
    window(app, move |app| {
        if retained {
            windows::release(app, "panel")?;
            windows::destroy_window(app, "panel")?;
        }
        windows::show_panel(app, false)?;
        let core = app.state::<Core>();
        let pending = || -> AppResult<usize> {
            Ok(core.visibility.lock().map_err(err)?.market_previews.keys()
                .filter(|key| key.starts_with("panel/")).count())
        };
        let before = pending()?;
        let started = Instant::now();
        windows::collapse(app)?;
        let after = pending()?;
        if after != 0
            || windows::open_panel_window(app).is_some()
            || app.get_webview_window("panel").is_some() != retained
        {
            return Err("快速收起后行情临时窗或面板 WebView 状态不符".into());
        }
        if retained {
            // 下一项要在原生首帧的交接窗口内测试点击，必须从空 WebView 开始。
            windows::release(app, "panel")?;
            windows::destroy_window(app, "panel")?;
        }
        let _ = send.send(json!({"pendingBeforeClose":before,"pendingAfterClose":after,"closeActionMs":started.elapsed().as_millis()}));
        Ok(())
    }).await?;
    let mut quick_close = closed.await.map_err(err)?;
    let checking = Instant::now();
    until(|| Ok(crate::market_frame::active_threads() == 0), 2)
        .await
        .map_err(|error| format!("关栏后原生绘制线程未及时退出：{error}"))?;
    quick_close["renderThreadsAfterClose"] = json!(0);
    quick_close["renderThreadWaitMs"] = json!(checking.elapsed().as_millis());
    let native_chart = verify_native_chart_click(app, &cards[0], true).await?;
    Ok(
        json!({"frames":frames,"componentPaintedMs":painted,"pendingWhenOpenReturned":pending_when_open_returned,"quickClose":quick_close,"nativeChart":native_chart}),
    )
}

async fn verify_native_chart_click(
    app: &AppHandle,
    id: &str,
    prioritize_chart: bool,
) -> AppResult<Value> {
    app.state::<Core>()
        .business
        .charts
        .enable_isolated_recovery_trace();
    use windows_sys::Win32::{
        Foundation::{HWND, POINT, RECT},
        UI::WindowsAndMessaging::{
            GetWindowRect, IsWindow, IsWindowVisible, PostMessageW, SendMessageTimeoutW,
            WindowFromPoint, SMTO_ABORTIFHUNG, WM_CANCELMODE, WM_LBUTTONDOWN, WM_LBUTTONUP,
            WM_MOUSEMOVE,
        },
    };
    let opened_at = Instant::now();
    let handle = app.clone();
    let opening = tokio::spawn(async move {
        window(&handle, move |app| {
            windows::show_panel_with_chart_priority(app, false, prioritize_chart)
        })
        .await
    });
    let target = |index: Option<usize>| -> AppResult<Option<NativeChartTarget>> {
        Ok(NATIVE_CHART_TARGETS
            .lock()
            .map_err(err)?
            .iter()
            .rev()
            .find(|entry| {
                entry.label == "panel"
                    && entry.instance == id
                    && entry.at >= opened_at
                    && index.is_none_or(|input| input == entry.input)
            })
            .cloned())
    };
    let target_deadline = opened_at + Duration::from_secs(6);
    let sample = loop {
        if let Some(sample) = target(None)? {
            break sample;
        }
        if Instant::now() >= target_deadline {
            return Err("热开侧栏时未建立原生走势图输入区域".into());
        }
        tokio::time::sleep(Duration::from_millis(5)).await;
    };
    let panel = app.get_webview_window("panel").ok_or("原生行情缺少侧栏")?;
    if sample.hidden_parent != Some(crate::desktop_native::handle(&panel)?)
        || phase("panel", opened_at, 4, None)["nativeFrame"]["visibleAtPaint"] != false
    {
        return Err("行情或点击区域提前显示，或未附着到同一隐藏侧栏".into());
    }
    let mut rect = RECT::default();
    let outside = POINT {
        x: sample.point.x,
        y: 8,
    };
    let screen = |rect: RECT, point: POINT| POINT {
        x: rect.left + point.x,
        y: rect.top + point.y,
    };
    // 点击点随侧栏滑入，等它真正进入屏幕并可命中后再派发。
    loop {
        let ready = unsafe {
            IsWindowVisible(sample.visual as HWND) != 0
                && IsWindowVisible(sample.input as HWND) != 0
                && GetWindowRect(sample.input as HWND, &mut rect) != 0
                && WindowFromPoint(screen(rect, sample.point)) as usize == sample.input
        };
        if ready {
            break;
        }
        if Instant::now() >= target_deadline {
            return Err("侧栏滑入时未命中原生走势图".into());
        }
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    let outside_hit = unsafe { WindowFromPoint(screen(rect, outside)) } as usize;
    if [sample.input, sample.visual].contains(&outside_hit) {
        return Err(format!(
            "走势图点击区域命中错误，图外 {outside_hit}，目标 {}",
            sample.input
        ));
    }
    let position = |p: POINT| ((p.y as u16 as u32) << 16 | p.x as u16 as u32) as isize;
    // 先确认滑出和取消的两次按键都没有打开详情。
    for (message, point) in [
        (WM_LBUTTONDOWN, sample.point),
        (WM_MOUSEMOVE, outside),
        (WM_LBUTTONUP, outside),
        (WM_LBUTTONDOWN, sample.point),
        (WM_CANCELMODE, sample.point),
        (WM_LBUTTONUP, sample.point),
    ] {
        if unsafe {
            SendMessageTimeoutW(
                sample.input as HWND,
                message,
                0,
                position(point),
                SMTO_ABORTIFHUNG,
                200,
                std::ptr::null_mut(),
            )
        } == 0
        {
            return Err("验收原生走势点击取消时窗口无响应".into());
        }
    }
    if target(Some(sample.input))?.is_none_or(|entry| entry.clicks != 0) {
        return Err("从走势图滑出或取消的点击被错误接收".into());
    }
    let send = |message| -> AppResult<()> {
        if unsafe { PostMessageW(sample.input as HWND, message, 0, position(sample.point)) } == 0 {
            return Err("投递原生走势图点击失败".into());
        }
        Ok(())
    };
    let sent_at = Instant::now();
    for _ in 0..2 {
        send(WM_LBUTTONDOWN)?;
        send(WM_LBUTTONUP)?;
    }
    opening.await.map_err(err)??;
    let label = format!("detail-{id}");
    let panel_key = format!("panel/{id}");
    until(
        || {
            let result = phase(&label, sent_at, 1, None);
            let core = app.state::<Core>();
            let panel_painted = core
                .visibility
                .lock()
                .map_err(err)?
                .market_frames
                .get(&panel_key)
                .is_some_and(|at| *at >= opened_at);
            Ok(!result["firstCandlesMs"].is_null()
                && (result["bootstrap"].is_null() || !result["componentPaintedMs"].is_null())
                && panel_painted)
        },
        10,
    )
    .await
    .map_err(|error| format!("点击原生走势图后，侧栏与详情未完成绘制：{error}"))?;
    let recorded = target(Some(sample.input))?.ok_or("缺少所测走势图")?;
    let (accepted, key) = recorded.click.ok_or("走势图未接收点击")?;
    let detail = app.get_webview_window(&label).ok_or("走势图详情窗未打开")?;
    let detail_url = detail.url().map_err(err)?;
    if component_entry(&detail_url) != Some("detail.html") {
        return Err("走势图详情未使用独立宿主入口".into());
    }
    let detail_frame = component_frame_url(&detail)
        .await?
        .ok_or("走势图组件页未加载")?;
    let chart_entry = component_entry(&detail_frame).ok_or("缺少 K 线入口")?;
    let page = detail_url
        .query_pairs()
        .find(|(name, _)| name == "page")
        .map(|(_, page)| page.into_owned());
    let panel_painted = app
        .state::<Core>()
        .visibility
        .lock()
        .map_err(err)?
        .market_frames
        .get(&panel_key)
        .copied()
        .ok_or("点击后侧栏未交接给组件")?;
    if recorded.clicks != 1
        || accepted >= panel_painted
        || key.symbol != "BTCUSDT"
        || key.market != "usd_m"
        || key.price_kind != PriceKind::Last
        || page.as_deref() != Some("market-chart:usd_m:BTCUSDT:last")
    {
        return Err(format!(
            "原生走势图点击过晚、重复或详情标的不匹配：点击 {} 次，{page:?}，{key:?}",
            recorded.clicks
        ));
    }
    let chart = phase(&label, sent_at, 1, None);
    if chart["sessionOpens"] != 1 {
        return Err(format!("详情首次加载换发了会话：{}", chart["sessionOpens"]));
    }
    let native = &chart["nativeFrame"];
    // 缺周期缓存须专门选用冷详情验收，默认仍要求首帧同时带报价和 K 线。
    let cold_detail = std::env::args().any(|arg| arg == "--market-check-cold-detail");
    let first_plot = ["nativeFrames", "nativeRefreshes"]
        .into_iter()
        .flat_map(|key| chart[key].as_array().into_iter().flatten())
        .filter(|frame| frame["charts"] == 1 && frame["quotes"] == 1)
        .filter_map(|frame| frame["paintedMs"].as_u64())
        .min();
    let quote_ms = native["paintedMs"].as_u64();
    let component_ms = chart["componentPaintedMs"].as_u64();
    if native["quotes"] != 1
        || native["charts"] != if cold_detail { 0 } else { 1 }
        || quote_ms.is_none()
        || quote_ms >= chart["firstSessionOpenedMs"].as_u64()
        || quote_ms >= component_ms
        || first_plot.is_none()
        || first_plot >= component_ms
        || (cold_detail && first_plot <= quote_ms)
    {
        return Err(format!(
            "详情原生首帧未先于网页显示实时报价和 K 线：{chart}"
        ));
    }
    let native_windows = NATIVE_FRAMES
        .lock()
        .map_err(err)?
        .iter()
        .filter(|frame| frame.label == label && frame.at >= sent_at && !frame.refresh)
        .map(|frame| (frame.hwnd, frame.at, frame.rect, frame.thread))
        .collect::<Vec<_>>();
    let [(early_hwnd, early_at, early_rect, early_thread), (owned_hwnd, owned_at, owned_rect, owned_thread)] =
        native_windows.as_slice()
    else {
        return Err(format!("详情缺少点击首帧或正式窗交接帧：{chart}"));
    };
    if early_rect.is_none()
        || early_rect != owned_rect
        || early_thread == owned_thread
        || owned_at.saturating_duration_since(sent_at).as_millis()
            > chart["firstSessionOpenedMs"].as_u64().unwrap_or_default() as u128
    {
        return Err(format!("详情未在同一位置交接给正式窗：{native_windows:?}"));
    }
    until(
        || {
            Ok([*early_hwnd, *owned_hwnd]
                .iter()
                .all(|handle| unsafe { IsWindow(*handle as HWND) } == 0))
        },
        1,
    )
    .await
    .map_err(|error| format!("正式图交接后详情原生窗口未释放：{error}"))?;
    let panel_timing = PANEL_OPEN.lock().map_err(err)?.clone();
    let webview_ready = panel_timing
        .as_ref()
        .map(|(_, ready)| ready.saturating_duration_since(opened_at).as_millis());
    let panel_phases = panel_timing.as_ref().map(|(timing, _)| timing);
    let panel_open_ms = panel_phases.and_then(|timing| timing["openActionMs"].as_u64());
    let early_before_panel = panel_open_ms.is_some_and(|elapsed| {
        early_at.saturating_duration_since(opened_at).as_millis() < u128::from(elapsed)
    });
    if !early_before_panel {
        return Err("详情点击首帧仍在等待侧栏窗口操作完成".into());
    }
    if panel_phases.is_none_or(|timing| timing["detailOpenedBeforePanelFocus"] != prioritize_chart)
        || (prioritize_chart
            && panel_open_ms.is_none_or(|elapsed| {
                owned_at.saturating_duration_since(opened_at).as_millis() >= u128::from(elapsed)
            }))
    {
        return Err("滑入期间点击的详情窗未按预期优先创建".into());
    }
    let mut management_entries = serde_json::Map::new();
    for page in ["rules", "history"] {
        let instance = id.to_owned();
        let entered_at = Instant::now();
        window(app, move |app| windows::detail_at(app, &instance, page)).await?;
        let ready_key = format!("{label}/{id}");
        until(
            || {
                let core = app.state::<Core>();
                let state = core.visibility.lock().map_err(err)?;
                Ok(state
                    .ready
                    .get(&ready_key)
                    .is_some_and(|at| *at >= entered_at))
            },
            5,
        )
        .await
        .map_err(|error| format!("行情管理页 {page} 未握手：{error}"))?;
        let route = component_frame_url(&detail)
            .await?
            .ok_or("行情管理页未加载")?;
        if component_entry(&route) != Some("index.html")
            || !route
                .query_pairs()
                .any(|(name, value)| name == "page" && value == page)
        {
            return Err(format!("行情管理页 {page} 加载了错误入口"));
        }
        management_entries.insert(page.into(), json!(component_entry(&route)));
    }
    window(app, move |app| {
        windows::release(app, &label)?;
        windows::destroy_window(app, &label)?;
        windows::collapse(app)
    })
    .await?;
    // 交接后输入窗口也应销毁，不能遮住正式组件。
    until(
        || {
            Ok(unsafe { IsWindow(sample.input as HWND) } == 0
                && crate::market_frame::active_threads() == 0)
        },
        2,
    )
    .await
    .map_err(|error| format!("交接和收栏后原生走势图输入未释放：{error}"))?;
    Ok(json!({
        "inputReadyMs":sample.at.duration_since(opened_at).as_millis(),
        "clickAcceptedMs":accepted.duration_since(opened_at).as_millis(),
        "clickDispatchMs":accepted.duration_since(sent_at).as_millis(),
        "panelWebViewReadyMs":webview_ready,
        "panelOpenActionMs":panel_open_ms,
        "previewHiddenUntilPanel":true,
        "detailOpenedBeforePanelFocus":prioritize_chart,
        "panelComponentPaintedMs":panel_painted.duration_since(opened_at).as_millis(),
        "detailCandlesAfterClickMs":chart["firstCandlesMs"],"detailSessionAfterClickMs":chart["firstSessionOpenedMs"],
        "detailWebviewReadyAfterClickMs":chart["detailWebviewReadyMs"],"detailSnapshot":chart["detailSnapshot"],
        "detailNativeFrame": native,"detailNativeFrameReleased":true,
        "detailColdQuoteFirst":cold_detail,"detailFirstNativeCandlesMs":first_plot,
        "detailOwnedFrameAfterClickMs":owned_at.saturating_duration_since(sent_at).as_millis(),
        "detailFrameBounds":early_rect,"detailBeforePanelOpenFinished":early_before_panel,
        "detailBootstrap":chart["bootstrap"],"detailComponentPaintedAfterClickMs":chart["componentPaintedMs"],
        "detailSessionOpens":chart["sessionOpens"],
        "detailHostEntry":component_entry(&detail_url),"detailComponentEntry":chart_entry,
        "managementComponentEntries":management_entries,
        "clicksAccepted":recorded.clicks,"outsidePassesThrough":true,
        "cancelledClicksIgnored":true,
        "inputReleased":true,
    }))
}

async fn control(port: u16, action: &str) -> AppResult<Value> {
    let result = crate::network::http_get(
        &crate::network::NetworkConfig::Direct,
        &format!("http://127.0.0.1:{port}/control/{action}"),
        &tokio_util::sync::CancellationToken::new(),
    )
    .await?;
    serde_json::from_str(&result).map_err(err)
}

async fn compare_chart_priority(app: &AppHandle, instance: &str) -> AppResult<Value> {
    window(app, windows::collapse).await?;
    let mut samples = Vec::new();
    for priority in [true, false, false, true] {
        samples.push(verify_native_chart_click(app, instance, priority).await?);
    }
    Ok(json!(samples))
}

pub(super) async fn execute(app: &AppHandle, c: &Config, report: &mut Value) -> AppResult<()> {
    let core = app.state::<Core>();
    let port = c.market_view_fixture().ok_or("缺少回环行情夹具端口")?;
    let seed: Value =
        serde_json::from_slice(&std::fs::read(c.root.join("seed.json")).map_err(err)?)
            .map_err(err)?;
    let instance = seed["instance"].as_str().ok_or("缺少行情组件实例")?;
    let rule = seed["rule"].as_str().ok_or("缺少对照规则")?;
    report["source"] = json!("独立 WebView2、隔离数据库和回环 WebSocket / REST 行情");
    report["coldPanel"] = panel(app).await?;
    window(app, windows::collapse).await?;
    report["warmPanel"] = panel(app).await?;
    let detail_label = format!("detail-{instance}");
    let started = Instant::now();
    let id = instance.to_owned();
    window(app, move |app| {
        windows::detail_at(app, &id, "market-chart:usd_m:BTCUSDT:last")
    })
    .await?;
    until(
        || {
            let result = phase(&detail_label, started, 1, None);
            Ok(!result["firstFreshQuoteMs"].is_null()
                && !result["firstCandlesMs"].is_null()
                && result["directory"]["requests"].as_u64().unwrap_or(0) > 0)
        },
        12,
    )
    .await?;
    report["detail"] = phase(&detail_label, started, 1, None);
    let label = detail_label.clone();
    window(app, move |app| {
        windows::release(app, &label)?;
        windows::destroy_window(app, &label)
    })
    .await?;
    if c.market_native_frame() {
        report["chartPriority"] = compare_chart_priority(app, instance).await?;
        super::save(c, report)?;
    }
    if app.get_webview_window("panel").is_none() {
        panel(app).await?;
    }
    let prior_events = events(app, rule)?;
    if prior_events != 0 {
        return Err("夹具价格低于阈值，但已触发警报".into());
    }
    control(port, "down").await?;
    until(
        || Ok(core.business.feed.snapshot()?["status"] == "reconnecting"),
        8,
    )
    .await?;
    let started = Instant::now();
    let up = control(port, "up").await?;
    let missing = up["missing"].as_u64().ok_or("夹具未返回断线缺口")?;
    let deadline = started + Duration::from_secs(12);
    while Instant::now() < deadline {
        if !phase("panel", started, 4, Some(missing))["repairedMs"].is_null()
            && events(app, rule)? == 1
        {
            break;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    let mut recovery = phase("panel", started, 4, Some(missing));
    recovery["observedForMs"] = json!(started.elapsed().as_millis());
    report["recovery"] = recovery;
    report["alertEventCount"] = json!(events(app, rule)?);
    super::save(c, report)?;
    if report["recovery"]["firstFreshQuoteMs"].is_null()
        || report["recovery"]["repairedMs"].is_null()
        || report["alertEventCount"] != 1
    {
        return Err("断线后报价、K 线缺口或唯一到价事件未恢复".into());
    }
    report["status"] = json!("passed");
    super::save(c, report)?;
    window(app, windows::quit).await
}
