//! 显式隔离验收入口：运行正式 Core、组件包与窗口协调器，不另建产品探针界面。
use crate::{
    alert_store,
    alerts::{self, MarketKey, PriceKind, Rule},
    business, presets,
    store::{err, now_ms, AppResult, Store},
    widgets, windows, Core,
};
use serde_json::{json, Value};
use std::{
    path::PathBuf,
    sync::atomic::Ordering,
    time::{Duration, Instant},
};
use tauri::{AppHandle, Manager};
mod market_view;
pub(crate) use market_view::{
    observe as observe_market_view, observe_native_chart_click, observe_native_chart_target,
    observe_native_market_frame, observe_panel_open,
};
#[derive(Clone)]
pub struct Config {
    pub root: PathBuf,
    pub report: PathBuf,
    pub mode: String,
}
impl Config {
    pub(crate) fn panel_reuse(&self) -> Option<bool> {
        if !self.market_check() {
            return None;
        }
        std::env::args().find_map(|arg| match arg.as_str() {
            "--market-panel-residency=retain"
            | "--market-panel-residency=native-retain"
            | "--market-panel-residency=native-low" => Some(true),
            "--market-panel-residency=destroy" | "--market-panel-residency=native" => Some(false),
            _ => None,
        })
    }

    pub(crate) fn market_native_frame(&self) -> bool {
        self.market_check()
            && std::env::args().any(|arg| {
                matches!(
                    arg.as_str(),
                    "--market-panel-residency=native"
                        | "--market-panel-residency=native-retain"
                        | "--market-panel-residency=native-low"
                )
            })
    }

    pub(crate) fn market_panel_low_memory(&self) -> bool {
        self.market_check()
            && std::env::args().any(|arg| arg == "--market-panel-residency=native-low")
    }

    pub(crate) fn market_native_poll_first_quote(&self) -> bool {
        self.market_native_frame()
            && std::env::args().any(|arg| arg == "--market-native-poll-first-quote")
    }

    pub(crate) fn market_panel_legacy_slide(&self) -> bool {
        self.market_native_frame()
            && std::env::args().any(|arg| arg == "--market-panel-legacy-slide")
    }

    pub(crate) fn market_panel_force_slide_clip(&self) -> bool {
        self.market_native_frame()
            && std::env::args().any(|arg| arg == "--market-panel-force-slide-clip")
    }

    pub(crate) fn market_panel_slide_geometry_baseline(&self) -> bool {
        self.market_native_frame()
            && std::env::args().any(|arg| arg == "--market-panel-slide-geometry-baseline")
    }

    pub(crate) fn market_panel_shared_browser(&self) -> bool {
        self.market_native_frame()
            && std::env::args().any(|arg| arg == "--market-panel-shared-browser")
    }

    pub(crate) fn market_native_entry(&self) -> bool {
        self.market_native_frame() && std::env::args().any(|arg| arg == "--market-native-entry")
    }

    pub(crate) fn market_desktop_restore_compare(&self) -> Option<bool> {
        if !self.market_native_entry() {
            return None;
        }
        std::env::args().find_map(|arg| match arg.as_str() {
            "--market-desktop-restore=batch" => Some(true),
            "--market-desktop-restore=serial" => Some(false),
            _ => None,
        })
    }

    pub(crate) fn market_hidden_panel_compare(&self) -> Option<bool> {
        if !self.market_native_entry() {
            return None;
        }
        std::env::args().find_map(|arg| match arg.as_str() {
            "--market-hidden-panel=early" => Some(true),
            "--market-hidden-panel=after" => Some(false),
            _ => None,
        })
    }

    pub(crate) fn market_startup_catalog(&self) -> Option<bool> {
        if !self.market_native_entry() {
            return None;
        }
        std::env::args().find_map(|arg| match arg.as_str() {
            "--market-startup-catalog=use" => Some(true),
            "--market-startup-catalog=ignore" => Some(false),
            _ => None,
        })
    }

    pub(crate) fn market_rest_cache_sweep(&self) -> Option<bool> {
        if !self.market_native_entry() {
            return None;
        }
        std::env::args().find_map(|arg| match arg.as_str() {
            "--market-rest-cache=sweep" => Some(true),
            "--market-rest-cache=retain" => Some(false),
            _ => None,
        })
    }

    pub(crate) fn market_settings_browser(&self) -> Option<bool> {
        if !self.market_native_entry() {
            return None;
        }
        std::env::args().find_map(|arg| match arg.as_str() {
            "--market-settings-browser=shared" => Some(true),
            "--market-settings-browser=separate" => Some(false),
            _ => None,
        })
    }

    pub(crate) fn market_recovery_proxy(&self) -> Option<u16> {
        self.market_native_entry()
            .then(|| {
                std::env::args().find_map(|arg| {
                    arg.strip_prefix("--market-recovery-proxy=")?
                        .parse::<u16>()
                        .ok()
                })
            })
            .flatten()
            .filter(|port| *port != 0)
    }

    pub(crate) fn isolated_market_display_profile(&self) -> bool {
        self.market_recovery_proxy().is_some()
            && std::env::args().any(|arg| arg == "--market-isolated-display-profile")
    }

    pub(crate) fn separate_market_panel_browser(&self) -> bool {
        self.market_recovery_proxy().is_some()
            && std::env::args().any(|arg| arg == "--market-separate-panel-browser")
    }

    pub(crate) fn market_full_view_rows(&self) -> bool {
        self.market_recovery_proxy().is_some()
            && std::env::args().any(|arg| arg == "--market-full-view-rows")
    }

    pub(crate) fn market_poll_quotes(&self) -> bool {
        self.market_recovery_proxy().is_some()
            && std::env::args().any(|arg| arg == "--market-poll-quotes")
    }

    pub(crate) fn market_serial_handshake(&self) -> bool {
        (self.market_recovery_proxy().is_some() || self.market_view_fixture().is_some())
            && std::env::args().any(|arg| arg == "--market-serial-handshake")
    }

    pub(crate) fn market_stream_only_recovery(&self) -> bool {
        std::env::args().any(|arg| arg == "--market-stream-only-recovery")
    }

    pub(crate) fn market_view_fixture(&self) -> Option<u16> {
        self.market_check()
            .then(|| {
                std::env::args().find_map(|arg| {
                    arg.strip_prefix("--market-view-fixture=")?
                        .parse::<u16>()
                        .ok()
                })
            })
            .flatten()
            .filter(|port| *port > 0)
    }

    pub fn market_check(&self) -> bool {
        self.mode == "widgetjs"
            && std::env::args().any(|arg| arg == "--widgetjs-check-package=market")
    }
    pub fn panel_shortcut_enabled(&self) -> bool {
        !self.independent_launch() || self.mode == "widgetjs-manual"
    }

    // 并排体验沿用日常行情与原生绘制路径，不占用已安装版本的单实例入口和快捷键。
    pub fn independent_launch(&self) -> bool {
        self.standalone_check() || self.mode == "trial"
    }

    pub(crate) fn lock_trial(&self) -> AppResult<Option<std::fs::File>> {
        if self.mode != "trial" {
            return Ok(None);
        }
        // Windows 上仅追加的句柄不能加独占锁。和常驻核心一样使用可读写、非截断句柄。
        let file = std::fs::File::options()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(self.root.join("trial.lock"))
            .map_err(err)?;
        match file.try_lock() {
            Ok(()) => Ok(Some(file)),
            Err(std::fs::TryLockError::WouldBlock) => Err("该隔离体验目录已被占用".into()),
            Err(error) => Err(err(error)),
        }
    }

    pub fn standalone_check(&self) -> bool {
        matches!(
            self.mode.as_str(),
            "panel"
                | "panel-performance"
                | "widgetjs"
                | "widgetjs-resume"
                | "widgetjs-manual"
                | "official-gallery"
                | "grid-preview"
                | "market-isolation"
        )
    }
}
fn append_lifecycle(path: &std::path::Path, event: &Value) -> std::io::Result<()> {
    use std::io::Write;
    // 后台请求与主线程事件可能同时到达，一条记录必须完整写入。
    static WRITER: std::sync::Mutex<()> = std::sync::Mutex::new(());
    let _guard = WRITER
        .lock()
        .map_err(|_| std::io::Error::other("退出记录锁不可用"))?;
    let mut line = serde_json::to_vec(event)?;
    line.push(b'\n');
    std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)?
        .write_all(&line)
}

// 仅隔离检查记录退出阶段，不读取或导出正常用户库。
pub(crate) fn trace_lifecycle(app: &AppHandle, mut event: Value) {
    let core = app.state::<Core>();
    let Some(config) = core
        .integration
        .as_ref()
        .filter(|config| config.standalone_check())
    else {
        return;
    };
    event["at"] = json!(now_ms());
    event["mode"] = json!(config.mode);
    let mut path = config.report.as_os_str().to_owned();
    path.push(".lifecycle.jsonl");
    if let Err(error) = append_lifecycle(&PathBuf::from(path), &event) {
        eprintln!("隔离退出阶段记录失败：{error}");
    }
}
pub fn parse(args: &[String]) -> AppResult<Option<Config>> {
    let flags = args
        .iter()
        .enumerate()
        .filter(|(_, s)| {
            s.starts_with("--desktop-integration")
                || matches!(s.as_str(), "--desktop-sandbox" | "--desktop-grid-preview")
        })
        .collect::<Vec<_>>();
    if flags.is_empty() {
        return Ok(None);
    }
    if flags.len() != 1 || args.iter().any(|a| a.starts_with("--g0-")) {
        return Err("桌面隔离参数不能重复或混合历史验收".into());
    }
    let (at, flag) = flags[0];
    let mode = match flag.as_str() {
        "--desktop-integration" => "first",
        "--desktop-integration-resume" => "resume",
        "--desktop-integration-surface" => "surface",
        "--desktop-integration-panel" => "panel",
        "--desktop-integration-panel-performance" => "panel-performance",
        "--desktop-integration-widgetjs" => "widgetjs",
        "--desktop-integration-widgetjs-resume" => "widgetjs-resume",
        "--desktop-integration-widgetjs-manual" => "widgetjs-manual",
        "--desktop-integration-trial" => "trial",
        "--desktop-integration-official-gallery" => "official-gallery",
        "--desktop-sandbox" => "manual",
        "--desktop-grid-preview" => "grid-preview",
        "--desktop-integration-market-isolation" => "market-isolation",
        _ => return Err("未知桌面隔离参数".into()),
    };
    let path = PathBuf::from(
        args.get(at + 1)
            .filter(|p| !p.starts_with("--"))
            .ok_or("缺少绝对隔离路径")?,
    );
    if !path.is_absolute() {
        return Err("隔离路径必须为绝对路径".into());
    }
    let root = if matches!(
        mode,
        "manual" | "widgetjs-manual" | "grid-preview" | "trial"
    ) {
        path.clone()
    } else {
        if path.extension().and_then(|s| s.to_str()) != Some("json") {
            return Err("报告须为JSON".into());
        }
        path.with_extension("")
    };
    if !root
        .file_name()
        .and_then(|s| s.to_str())
        .is_some_and(|s| s.starts_with("desktop-integration-"))
    {
        return Err("只接受desktop-integration-开头的独立测试目录".into());
    }
    if matches!(
        mode,
        "first"
            | "panel"
            | "panel-performance"
            | "widgetjs"
            | "official-gallery"
            | "market-isolation"
    ) {
        if root.exists() || path.exists() {
            return Err("不覆盖已存在的报告或测试目录".into());
        }
    } else if !root.join("isolated-test-data.marker").is_file() {
        return Err("目录缺少隔离测试标识，拒绝访问".into());
    }
    Ok(Some(Config {
        root,
        report: path,
        mode: mode.into(),
    }))
}
fn rule(name: &str) -> Rule {
    Rule {
        condition: Default::default(),
        notification_channel: Default::default(),
        id: uuid::Uuid::new_v4().to_string(),
        revision: 1,
        name: name.into(),
        key: MarketKey::binance("BTCUSDT", PriceKind::Mark),
        direction: alerts::Direction::Up,
        threshold: "0.00000001".into(),
        mode: alerts::Mode::Once,
        cooldown_ms: 0,
        enabled: true,
        notification: false,
        sound: false,
    }
}
pub fn prepare(c: &Config) -> AppResult<()> {
    if c.mode == "market-isolation" {
        std::fs::create_dir(&c.root).map_err(err)?;
        std::fs::write(
            c.root.join("isolated-test-data.marker"),
            b"SoulDesk market process isolation",
        )
        .map_err(err)?;
        let store = Store::open(c.root.clone())?;
        store.save_preference(
            crate::reminder_store::Channel::Island.preference_key(),
            "true",
        )?;
        let mut rule = rule("进程隔离短时触线");
        rule.threshold = "100".into();
        rule.notification = true;
        rule.notification_channel = alerts::NotificationChannel::Island;
        alert_store::save_rule(&store, &rule, None)?;
        return Ok(());
    }
    if c.mode == "official-gallery" {
        std::fs::create_dir(&c.root).map_err(err)?;
        std::fs::write(
            c.root.join("isolated-test-data.marker"),
            b"SoulDesk isolated official gallery check",
        )
        .map_err(err)?;
        return Ok(());
    }
    if c.mode == "panel-performance" {
        std::fs::create_dir(&c.root).map_err(err)?;
        std::fs::write(
            c.root.join("isolated-test-data.marker"),
            b"SoulDesk isolated panel performance check",
        )
        .map_err(err)?;
        let store = Store::open(c.root.clone())?;
        for (package, count, start_y) in [
            ("local.souldesk.widgetjs.base-panel", 1, 0),
            ("local.souldesk.widgetjs.pomodoro", 1, 350),
            ("local.souldesk.widgetjs.todo", 10, 4000),
        ] {
            let staged = widgets::stage_bytes(
                &store,
                presets::find(package)?
                    .ok_or("缺少性能检查组件")?
                    .archive()?,
            )?;
            widgets::activate(&store, &staged)?;
            for index in 0..count {
                let id = widgets::create_instance_at(&store, package, "panel")?;
                let size = if package.ends_with(".todo") {
                    440.
                } else {
                    300.
                };
                store.save_panel_layout(
                    &id,
                    crate::panel::Layout {
                        x: 0.,
                        y: f64::from(start_y + index * 480),
                        width: 400.,
                        height: size,
                    },
                )?;
            }
        }
        return Ok(());
    }
    if c.mode == "widgetjs" {
        std::fs::create_dir(&c.root).map_err(err)?;
        std::fs::write(
            c.root.join("isolated-test-data.marker"),
            b"SoulDesk isolated WidgetJS port checks",
        )
        .map_err(err)?;
        std::fs::write(c.root.join("seed.json"), b"{}").map_err(err)?;
        if c.market_view_fixture().is_some() || c.panel_reuse().is_some() {
            market_view::prepare(c)?;
        }
        return Ok(());
    }
    if c.mode == "panel" {
        std::fs::create_dir(&c.root).map_err(err)?;
        std::fs::write(
            c.root.join("isolated-test-data.marker"),
            b"SoulDesk isolated panel check",
        )
        .map_err(err)?;
        let store = Store::open(c.root.clone())?;
        let staged = widgets::stage_bytes(
            &store,
            presets::verification_fixture("local.fixture.surface")?
                .ok_or("缺少时钟")?
                .archive()?,
        )?;
        widgets::activate(&store, &staged)?;
        let id = widgets::create_instance(&store, "local.fixture.surface")?;
        std::fs::write(
            c.root.join("seed.json"),
            serde_json::to_vec(&json!({"clock":id})).map_err(err)?,
        )
        .map_err(err)?;
        return Ok(());
    }
    if c.mode != "first" {
        return Ok(());
    }
    std::fs::create_dir(&c.root).map_err(err)?;
    std::fs::write(
        c.root.join("isolated-test-data.marker"),
        b"SoulDesk isolated integration; never normal data",
    )
    .map_err(err)?;
    let store = Store::open(c.root.clone())?;
    let mut seed = json!({});
    for (name, key) in [
        ("local.fixture.surface", "clock"),
        ("local.souldesk.market", "market"),
    ] {
        let bytes = presets::find(name)?.ok_or("缺少隔离验收包")?.archive()?;
        let staged = widgets::stage_bytes(&store, bytes)?;
        widgets::activate(&store, &staged)?;
        let id = widgets::create_instance(&store, name)?;
        seed[key] = json!(id);
    }
    {
        let db = store.db.lock().map_err(err)?;
        db.execute(
            "UPDATE widget_instances SET settings=?1,storage=?2 WHERE id=?3",
            rusqlite::params![
                r#"{"title":"迁移保留的时钟","showSeconds":true}"#,
                r#"{"note":"非空隔离配置"}"#,
                seed["clock"].as_str().unwrap()
            ],
        )
        .map_err(err)?;
    }
    business::save_watchlist(
        &store,
        seed["market"].as_str().unwrap(),
        &["BTCUSDT".into()],
    )?;
    let r = rule("迁移夹具：已处理单次规则");
    alert_store::save_rule(&store, &r, None)?;
    let t = now_ms();
    let quote = alerts::Observation {
        key: r.key.clone(),
        price: "100".into(),
        source_utc_ms: t,
        received_mono_ms: 0,
        generation: 1,
        ordinal: 1,
        recovered: false,
        valid: true,
    };
    alert_store::Engine::default().process(
        &store,
        &quote,
        alerts::Context {
            clock: alerts::Clock {
                utc_ms: t,
                mono_ms: 0,
            },
            generation: 1,
            source_now_utc_ms: t,
        },
    )?;
    seed["completedRule"] = json!(r.id);
    seed["seedEventIsSynthetic"] = json!(true);
    // 仅将刚创建的测试夹具还原成真实旧结构，用于随后正常 Store::open 的 v3→v4 迁移。
    {
        let db = store.db.lock().map_err(err)?;
        db.execute_batch("ALTER TABLE widget_instances DROP COLUMN location;ALTER TABLE widget_instances DROP COLUMN visible;ALTER TABLE widget_instances DROP COLUMN pinned;PRAGMA user_version=3;").map_err(err)?;
    }
    drop(store);
    std::fs::write(
        c.root.join("seed.json"),
        serde_json::to_vec_pretty(&seed).map_err(err)?,
    )
    .map_err(err)
}
fn save(c: &Config, value: &Value) -> AppResult<()> {
    std::fs::write(&c.report, serde_json::to_vec_pretty(value).map_err(err)?).map_err(err)
}
pub(crate) fn check(report: &mut Value, name: &str, passed: bool, details: Value) -> AppResult<()> {
    report["checks"]
        .as_array_mut()
        .unwrap()
        .push(json!({"name":name,"passed":passed,"details":details,"time":now_ms()}));
    if let Some(path) = report["reportPath"].as_str() {
        std::fs::write(path, serde_json::to_vec_pretty(report).map_err(err)?).map_err(err)?;
    }
    if passed {
        Ok(())
    } else {
        Err(format!("集成检查失败：{name}"))
    }
}
async fn window<T: Send + 'static>(
    app: &AppHandle,
    action: impl FnOnce(&AppHandle) -> AppResult<T> + Send + 'static,
) -> AppResult<T> {
    let handle = app.clone();
    tauri::async_runtime::spawn_blocking(move || windows::serialized(&handle, action))
        .await
        .map_err(err)?
}
async fn until(mut condition: impl FnMut() -> AppResult<bool>, seconds: u64) -> AppResult<()> {
    let deadline = Instant::now() + Duration::from_secs(seconds);
    loop {
        if condition()? {
            return Ok(());
        }
        if Instant::now() >= deadline {
            return Err("正式集成条件等待超时".into());
        }
        tokio::time::sleep(Duration::from_millis(150)).await;
    }
}
fn session_count(app: &AppHandle, id: &str) -> usize {
    app.state::<Core>()
        .sessions
        .0
        .lock()
        .unwrap()
        .values()
        .filter(|s| s.instance == id && s.preview.is_none())
        .count()
}
fn events(app: &AppHandle, id: &str) -> AppResult<usize> {
    Ok(
        alert_store::list_events(&app.state::<Core>().store, 0, 100)?
            .iter()
            .filter(|e| e["ruleId"] == id)
            .count(),
    )
}
async fn execute(app: &AppHandle, c: &Config, report: &mut Value) -> AppResult<()> {
    if c.mode == "official-gallery" {
        let main = window(app, |app| {
            windows::build(app, "main", "index.html".into(), 700., 520.)
        })
        .await?;
        crate::official_gallery::acceptance::run(app, &main, report).await?;
        report["status"] = json!("passed");
        save(c, report)?;
        return window(app, windows::quit).await;
    }
    if c.mode == "panel-performance" {
        return execute_panel_performance(app, c, report).await;
    }
    if c.mode == "widgetjs" || c.mode == "widgetjs-resume" {
        return execute_widgetjs(app, c, report).await;
    }
    let seed: Value =
        serde_json::from_slice(&std::fs::read(c.root.join("seed.json")).map_err(err)?)
            .map_err(err)?;
    let clock = seed["clock"].as_str().ok_or("缺少测试时钟")?.to_owned();
    if c.mode == "panel" {
        return execute_panel(app, c, report, clock).await;
    }
    let market = seed["market"].as_str().ok_or("缺少测试行情")?.to_owned();
    if c.mode == "surface" {
        until(|| Ok(app.get_webview_window("edge").is_some()), 15).await?;
        #[cfg(windows)]
        {
            let edge = app.get_webview_window("edge").ok_or("缺少侧边入口")?;
            let actual = crate::desktop_native::describe(&edge);
            let width = actual["rect"]["width"].as_u64().ok_or("入口尺寸无效")?;
            let height = actual["rect"]["height"].as_u64().ok_or("入口尺寸无效")?;
            let scale = edge.scale_factor().map_err(err)?;
            check(
                report,
                "edge-has-only-explicit-thin-hit-area",
                width == (12. * scale).round() as u64 && height == (100. * scale).round() as u64,
                json!({"actual":actual,"logicalWidth":12,"logicalHeight":100}),
            )?;
        }
        window(app, |app| {
            windows::show_panel(app, false)?;
            windows::show(app, false)
        })
        .await?;
        report["status"] = json!("automatic-complete-manual-observation-pending");
        save(c, report)?;
        return Ok(());
    }
    if c.mode == "first" {
        until(
            || Ok(session_count(app, &clock) == 1 && session_count(app, &market) == 1),
            20,
        )
        .await?;
        check(
            report,
            "startup-desktop-without-manager-or-panel",
            app.get_webview_window("main").is_none() && app.get_webview_window("panel").is_none(),
            json!({"clockSessions":session_count(app,&clock),"marketSessions":session_count(app,&market)}),
        )?;
        let backup = std::fs::read_dir(c.root.join("backups"))
            .map_err(err)?
            .filter_map(Result::ok)
            .map(|e| e.path())
            .find(|p| {
                p.file_name()
                    .unwrap()
                    .to_string_lossy()
                    .starts_with("before-v3-")
            })
            .ok_or("缺少v3迁移备份")?;
        let db = rusqlite::Connection::open_with_flags(
            &backup,
            rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY,
        )
        .map_err(err)?;
        let version: u32 = db
            .query_row("PRAGMA user_version", [], |r| r.get(0))
            .map_err(err)?;
        let integrity: String = db
            .query_row("PRAGMA quick_check", [], |r| r.get(0))
            .map_err(err)?;
        check(
            report,
            "nonempty-v3-migration-backup",
            version == 3
                && integrity == "ok"
                && windows::instance(app, &clock)?["settings"]["title"] == "迁移保留的时钟"
                && business::watchlist(&app.state::<Core>().store, &market)? == ["BTCUSDT"],
            json!({"backup":backup,"version":version,"integrity":integrity,"seedEventIsSynthetic":true}),
        )?;
        // 通过正常包试加载路径导入外部 ZIP，再用正常添加入口创建独立实例。
        let package = c.root.join("external-card.zip");
        std::fs::write(
            &package,
            presets::verification_fixture("local.fixture.document")?
                .unwrap()
                .archive()?,
        )
        .map_err(err)?;
        crate::packages::install(app, &package).await?;
        let card = crate::create_instance(app.clone(), "local.fixture.document".into()).await?;
        let second = crate::create_instance(app.clone(), "local.fixture.document".into()).await?;
        let absent = app.get_webview_window("panel").is_none();
        window(app, |app| windows::show_panel(app, false)).await?;
        let (first, next) = (card.clone(), second.clone());
        window(app, move |app| {
            windows::show_instance(app, &first)?;
            windows::show_instance(app, &next)
        })
        .await?;
        report["card"] = json!(card);
        report["secondCard"] = json!(second);
        check(
            report,
            "normal-zip-trial-and-add-without-opening-panel",
            absent && session_count(app, &card) == 1 && session_count(app, &second) == 1,
            json!({"card":card,"secondCard":second,"trials":app.state::<Core>().trials.lock().map_err(err)?.len()}),
        )?;
        let token = app
            .state::<Core>()
            .sessions
            .0
            .lock()
            .map_err(err)?
            .iter()
            .find(|(_, s)| s.instance == card)
            .map(|(t, _)| t.clone())
            .ok_or("卡片缺少会话")?;
        widgets::gateway(
            &app.state::<Core>().store,
            &app.state::<Core>().sessions,
            "panel",
            &token,
            "settings.update",
            json!({"message":"正式集成保存，重启后保留"}),
        )?;
        let id = card.clone();
        window(app, move |app| windows::move_to(app, &id, "panel")).await?;
        let id = card.clone();
        window(app, move |app| windows::move_to(app, &id, "desktop")).await?;
        check(
            report,
            "desktop-panel-roundtrip-one-primary",
            session_count(app, &card) == 1
                && windows::instance(app, &card)?["settings"]["message"]
                    == "正式集成保存，重启后保留",
            Value::Null,
        )?;
        for target in ["panel", "desktop"] {
            if target == "desktop" {
                let id = card.clone();
                window(app, move |app| windows::move_to(app, &id, "panel")).await?;
            }
            let old = windows::instance(app, &card)?["location"].clone();
            *app.state::<Core>().transfer_failure.lock().map_err(err)? =
                Some(format!("{card}/{target}"));
            let id = card.clone();
            let target = target.to_owned();
            let result = window(app, move |app| windows::move_to(app, &id, &target)).await;
            check(
                report,
                "post-mounted-target-failure-rolls-back",
                result
                    .as_ref()
                    .err()
                    .is_some_and(|e| e.contains("受控失败"))
                    && windows::instance(app, &card)?["location"] == old
                    && session_count(app, &card) == 1,
                json!({"restoredLocation":old,"result":result.err()}),
            )?;
        }
        let id = card.clone();
        window(app, move |app| windows::move_to(app, &id, "desktop")).await?;
        let id = card.clone();
        window(app, move |app| windows::hide_instance(app, &id)).await?;
        check(
            report,
            "hide-releases-only-target",
            session_count(app, &card) == 0 && session_count(app, &second) == 1,
            Value::Null,
        )?;
        let id = card.clone();
        window(app, move |app| windows::restore_instance(app, &id)).await?;
        // 实际发出 WM_CLOSE，通过正式系统关闭处理器隐藏，再恢复。
        #[cfg(windows)]
        {
            let w = app
                .get_webview_window(&format!("float-{card}"))
                .ok_or("缺少组件窗口")?;
            let h = crate::desktop_native::handle(&w)?;
            unsafe {
                windows_sys::Win32::UI::WindowsAndMessaging::PostMessageW(
                    h as _,
                    windows_sys::Win32::UI::WindowsAndMessaging::WM_CLOSE,
                    0,
                    0,
                );
            }
        }
        until(
            || {
                Ok(windows::instance(app, &card)?["visible"] == false
                    && session_count(app, &card) == 0)
            },
            8,
        )
        .await?;
        let id = card.clone();
        window(app, move |app| windows::restore_instance(app, &id)).await?;
        check(
            report,
            "system-close-hide-and-restore",
            session_count(app, &card) == 1,
            Value::Null,
        )?;
        window(app, |app| {
            windows::save_panel(app, 0.46, 0.2)?;
            windows::show(app, false)?;
            windows::collapse(app)?;
            windows::release(app, "main")?;
            windows::destroy_window(app, "main")
        })
        .await?;
        check(
            report,
            "management-close-panel-collapse-keep-desktop",
            session_count(app, &card) == 1
                && app.get_webview_window("main").is_none()
                && app.get_webview_window("panel").is_none(),
            Value::Null,
        )?;
        let id = clock.clone();
        window(app, move |app| {
            windows::pin(app, &id)?;
            windows::pin(app, &id)
        })
        .await?;
        check(
            report,
            "topmost-return-to-desktop",
            windows::instance(app, &clock)?["pinned"] == false,
            Value::Null,
        )?;
        // 真实网络验收：目录与20个自选来自当前币安公开源，绝不注入合成行情。
        until(
            || {
                Ok(!app
                    .state::<Core>()
                    .business
                    .feed
                    .state
                    .lock()
                    .map_err(err)?
                    .catalog
                    .is_empty())
            },
            70,
        )
        .await?;
        let catalog = app
            .state::<Core>()
            .business
            .feed
            .state
            .lock()
            .map_err(err)?
            .catalog
            .clone();
        let mut symbols = Vec::new();
        for s in [
            "BTCUSDT", "ETHUSDT", "SOLUSDT", "BNBUSDT", "XRPUSDT", "DOGEUSDT", "ADAUSDT",
            "LINKUSDT", "AVAXUSDT", "LTCUSDT", "BCHUSDT", "DOTUSDT", "SUIUSDT", "TRXUSDT",
            "NEARUSDT", "UNIUSDT", "AAVEUSDT", "ETCUSDT", "FILUSDT",
        ] {
            if catalog
                .iter()
                .any(|c| c.symbol == s && c.status == "TRADING")
            {
                symbols.push(s.to_owned());
            }
        }
        if let Some(c) = catalog
            .iter()
            .find(|c| c.contract_type == "TRADIFI_PERPETUAL" && c.status == "TRADING")
        {
            if !symbols.contains(&c.symbol) {
                symbols.push(c.symbol.clone());
            }
        }
        for c in catalog.iter().filter(|c| c.status == "TRADING") {
            if symbols.len() >= 20 {
                break;
            }
            if !symbols.contains(&c.symbol) {
                symbols.push(c.symbol.clone());
            }
        }
        symbols.truncate(20);
        business::save_watchlist(&app.state::<Core>().store, &market, &symbols)?;
        until(
            || {
                let snap = app.state::<Core>().business.feed.snapshot()?;
                Ok(symbols.iter().all(|s| {
                    ["last", "mark"].iter().all(|kind| {
                        snap["quotes"].as_array().unwrap().iter().any(|q| {
                            q["key"]["symbol"] == *s
                                && q["key"]["priceKind"] == *kind
                                && q["quality"] == "fresh"
                        })
                    })
                }))
            },
            70,
        )
        .await?;
        check(
            report,
            "real-20-contracts-last-and-mark",
            symbols.len() == 20,
            json!({"symbols":symbols,"feed":app.state::<Core>().business.feed.snapshot()?,"synthetic":false}),
        )?;
        let r = rule("真实行情：视图隐藏后单次到价");
        alert_store::save_rule(&app.state::<Core>().store, &r, None)?;
        report["liveRule"] = json!(r.id);
        window(app, windows::hide_all).await?;
        until(|| Ok(events(app, &r.id)? == 1), 45).await?;
        check(
            report,
            "real-alert-with-zero-views",
            app.webview_windows().is_empty()
                && app
                    .state::<Core>()
                    .sessions
                    .0
                    .lock()
                    .map_err(err)?
                    .is_empty()
                && events(app, &r.id)? == 1,
            json!({"notification":false,"sound":false,"events":alert_store::list_events(&app.state::<Core>().store,0,10)?}),
        )?;
        window(app, windows::restore).await?;
        window(app, windows::save_all_geometry).await?;
        report["status"] = json!("restart-ready");
        save(c, report)?;
        window(app, |app| {
            for label in app.webview_windows().keys() {
                windows::release(app, label)?;
                windows::destroy_window(app, label)?;
            }
            app.state::<Core>().business.feed.cancel.cancel();
            app.state::<Core>().quitting.store(true, Ordering::Relaxed);
            app.exit(0);
            Ok(())
        })
        .await?;
    } else {
        let card = report["card"].as_str().ok_or("缺少首轮卡片")?.to_owned();
        until(
            || {
                Ok(session_count(app, &card) == 1
                    && session_count(app, &clock) == 1
                    && session_count(app, &market) == 1)
            },
            20,
        )
        .await?;
        check(
            report,
            "restart-config-geometry-and-panel-preferences",
            windows::instance(app, &card)?["settings"]["message"] == "正式集成保存，重启后保留"
                && windows::panel_preferences(app)? == json!({"ratio":0.46,"tint":0.2})
                && app.get_webview_window("main").is_none()
                && app.get_webview_window("panel").is_none(),
            json!({"cardLayout":app.state::<Core>().store.window_layout(&format!("float-{card}"))?,"panel":windows::panel_preferences(app)?}),
        )?;
        let id = report["liveRule"]
            .as_str()
            .ok_or("缺少真实规则")?
            .to_owned();
        until(
            || {
                Ok(app.state::<Core>().business.feed.snapshot()?["quotes"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .any(|q| {
                        q["key"]["symbol"] == "BTCUSDT"
                            && q["key"]["priceKind"] == "mark"
                            && q["quality"] == "fresh"
                    }))
            },
            70,
        )
        .await?;
        check(
            report,
            "restart-fresh-price-without-alert-replay",
            events(app, &id)? == 1,
            json!({"eventCount":events(app,&id)?}),
        )?;
        let target = market.clone();
        window(app, move |app| windows::detail(app, &target)).await?;
        until(|| Ok(session_count(app, &market) == 2), 15).await?;
        check(
            report,
            "detail-role-keeps-primary",
            session_count(app, &market) == 2,
            Value::Null,
        )?;
        let target = market.clone();
        window(app, move |app| {
            windows::release(app, &format!("detail-{target}"))?;
            windows::destroy_window(app, &format!("detail-{target}"))?;
            windows::show_panel(app, false)?;
            windows::show(app, false)
        })
        .await?;
        report["status"] = json!("automatic-complete-manual-observation-pending");
        report["manual"] = json!({"desktopCoverageAndWinD":"未验证","naturalCrossApplicationTyping":"未验证","focusedAndUnfocusedAcrylic":"未验证","panelHeightAndTaskbar":"未验证","installedUpgrade":"未验证"});
        #[cfg(windows)]
        {
            report["windows"] = json!(app
                .webview_windows()
                .values()
                .map(crate::desktop_native::describe)
                .collect::<Vec<_>>());
        }
        report["normalDatabaseOpened"] = json!(false);
        save(c, report)?;
    }
    Ok(())
}
// 用同一组隔离组件测量正式窗口和进程树。探针不派发系统输入，不经过网络。
async fn execute_panel_performance(
    app: &AppHandle,
    c: &Config,
    report: &mut Value,
) -> AppResult<()> {
    let core = app.state::<Core>();
    let mut known = std::collections::BTreeMap::new();
    let mut memory = || -> AppResult<u64> {
        Ok(crate::view_probe::processes(&mut known)?
            .iter()
            .filter_map(|p| p["privateBytes"].as_u64())
            .sum())
    };
    let mut rounds = Vec::new();
    for _ in 0..4 {
        let started = Instant::now();
        let opening = tokio::spawn({
            let app = app.clone();
            async move { window(&app, |app| windows::show_panel(app, false)).await }
        });
        let deadline = started + Duration::from_secs(15);
        let first_visible = loop {
            if app
                .get_webview_window("panel")
                .is_some_and(|w| w.is_visible().unwrap_or(false))
            {
                break started.elapsed().as_millis();
            }
            if Instant::now() >= deadline {
                return Err("性能检查未观察到面板展开".into());
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        };
        opening.await.map_err(err)??;
        let expanded_ms = started.elapsed().as_millis();
        tokio::time::sleep(Duration::from_secs(2)).await;
        let open_sessions = core.sessions.0.lock().map_err(err)?.len();
        let expanded_bytes = memory()?;
        window(app, windows::collapse).await?;
        tokio::time::sleep(Duration::from_secs(2)).await;
        let collapsed_bytes = memory()?;
        let closed_sessions = core.sessions.0.lock().map_err(err)?.len();
        let collapsed_window = app.get_webview_window("panel").is_none();
        rounds.push(
            json!({"firstVisibleMs":first_visible,"expandedMs":expanded_ms,
            "openPrivateBytes":expanded_bytes,"closedPrivateBytes":collapsed_bytes,
            "openSessions":open_sessions,"closedSessions":closed_sessions}),
        );
        if !collapsed_window || closed_sessions != 0 {
            return Err("收起后面板窗口或展示会话仍在运行".into());
        }
    }
    report["rounds"] = json!(rounds);
    report["scope"] =
        json!("12 个同组真实组件、4 次连续开合；每次静置 2 秒采样宿主及 WebView2 后代私有内存");
    check(
        report,
        "panel-performance-open-and-release",
        true,
        json!(null),
    )?;
    report["status"] = json!("passed");
    save(c, report)?;
    window(app, windows::quit).await
}
// 等待正式页面的指定按钮就绪，只发送一次事件，不注入系统鼠标输入。
async fn panel_ui_event(
    app: &AppHandle,
    label: &str,
    selector: &str,
    event: &str,
) -> AppResult<()> {
    let selector = serde_json::to_string(selector).map_err(err)?;
    let script = format!("(()=>{{const node=document.querySelector({selector});if(!node)return false;{event};return true;}})()");
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        let (send, mut receive) = tokio::sync::mpsc::channel(1);
        app.get_webview_window(label)
            .ok_or("专项检查窗口未打开")?
            .eval_with_callback(&script, move |value| {
                let _ = send.try_send(value);
            })
            .map_err(err)?;
        let value = tokio::time::timeout(Duration::from_secs(3), receive.recv())
            .await
            .map_err(err)?
            .ok_or("专项检查页面没有返回结果")?;
        if value == "true" {
            return Ok(());
        }
        if Instant::now() >= deadline {
            return Err(format!(
                "专项检查按钮未就绪：{label}/{selector}，结果：{value}"
            ));
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
}
#[cfg(windows)]
async fn panel_browser_process_id(window: tauri::WebviewWindow) -> AppResult<u32> {
    let (send, receive) = tokio::sync::oneshot::channel();
    window
        .with_webview(move |platform| {
            let result = unsafe {
                platform.controller().CoreWebView2().and_then(|webview| {
                    let mut pid = 0;
                    webview.BrowserProcessId(&mut pid)?;
                    Ok(pid)
                })
            };
            let _ = send.send(result.map_err(err));
        })
        .map_err(err)?;
    let pid = tokio::time::timeout(Duration::from_secs(3), receive)
        .await
        .map_err(err)?
        .map_err(err)??;
    (pid != 0)
        .then_some(pid)
        .ok_or("WebView2 浏览器进程号无效".into())
}

async fn execute_panel(
    app: &AppHandle,
    c: &Config,
    report: &mut Value,
    clock: String,
) -> AppResult<()> {
    until(|| Ok(session_count(app, &clock) == 1), 20).await?;
    let id = clock.clone();
    window(app, move |app| {
        if let Some(w) = app.get_webview_window(&format!("float-{id}")) {
            windows::save_geometry(&w)?;
        }
        let mut settings: crate::panel::Preferences =
            serde_json::from_value(windows::panel_preferences(app)?).map_err(err)?;
        settings.slide_in_ms = 0;
        settings.slide_out_ms = 0;
        windows::save_panel_settings(app, settings)
    })
    .await?;
    let original = app
        .state::<Core>()
        .store
        .window_layout(&format!("float-{clock}"))?;
    let id = clock.clone();
    window(app, move |app| windows::move_to(app, &id, "panel")).await?;
    check(
        report,
        "move-to-panel-keeps-it-closed",
        app.get_webview_window("panel").is_none() && session_count(app, &clock) == 0,
        Value::Null,
    )?;
    let id = clock.clone();
    window(app, move |app| {
        windows::hide_instance(app, &id)?;
        windows::restore_instance(app, &id)
    })
    .await?;
    let added = crate::create_instance(app.clone(), "local.fixture.surface".into()).await?;
    check(
        report,
        "add-and-restore-keep-panel-closed",
        app.get_webview_window("panel").is_none()
            && windows::instance(app, &clock)?["visible"] == true
            && windows::instance(app, &added)?["location"] == "panel",
        Value::Null,
    )?;
    let id = clock.clone();
    window(app, move |app| {
        windows::remove_instance(app, &added)?;
        windows::show_panel(app, false)?;
        windows::show_instance(app, &id)
    })
    .await?;
    check(
        report,
        "panel-zero-animation-loads-real-widget",
        session_count(app, &clock) == 1
            && app.get_webview_window(&format!("float-{clock}")).is_none(),
        json!({"clock":clock}),
    )?;
    panel_ui_event(app, "panel", ".panel-scroll", r#"
        const host = window.__TAURI_INTERNALS__;
        const token = window.__SOULDESK_HOST_TOKEN__;
        if (!host?.invoke || !token) return false;
        if (window.__panelPermissionProbe === undefined) {
          window.__panelPermissionProbe = 'running';
          const headers = {'x-souldesk-host': token};
          Promise.allSettled([
            host.invoke('snapshot', {}, {headers}),
            host.invoke('snapshot'),
            host.invoke('business_settings', {action:'get'}, {headers}),
          ]).then(([read, missingToken, managementOnly]) => {
            window.__panelPermissionProbe = read.status === 'fulfilled' && read.value.panelOpen === true
              && !('diagnostics' in read.value) && !('events' in read.value)
              && read.value.instances.every(instance => instance.location === 'panel' && !('settings' in instance))
              && missingToken.status === 'rejected' && String(missingToken.reason).includes('CAPABILITY_DENIED')
              && managementOnly.status === 'rejected' && /not allowed|denied/i.test(String(managementOnly.reason));
          });
        }
        if (window.__panelPermissionProbe !== true) return false;
    "#).await?;
    check(
        report,
        "panel-first-navigation-ipc-and-permissions",
        true,
        Value::Null,
    )?;
    #[cfg(windows)]
    {
        let panel = app.get_webview_window("panel").ok_or("缺少面板窗口")?;
        let edge = app.get_webview_window("edge").ok_or("缺少侧边入口窗口")?;
        let (panel, edge) = tokio::try_join!(
            panel_browser_process_id(panel),
            panel_browser_process_id(edge)
        )?;
        check(
            report,
            "panel-keeps-an-independent-browser-process",
            panel != edge,
            Value::Null,
        )?;
    }
    let layout = crate::panel::Layout {
        x: 25.0,
        y: 45.0,
        width: 360.0,
        height: 220.0,
    };
    app.state::<Core>()
        .store
        .save_panel_layout(&clock, layout)?;
    windows::changed(app)?;
    let mut settings: crate::panel::Preferences =
        serde_json::from_value(windows::panel_preferences(app)?).map_err(err)?;
    settings.slide_in_ms = 150;
    settings.slide_out_ms = 150;
    let primary = app.primary_monitor().map_err(err)?;
    let secondary = app
        .available_monitors()
        .map_err(err)?
        .into_iter()
        .find(|monitor| {
            monitor.name().is_some()
                && primary
                    .as_ref()
                    .is_some_and(|primary| primary.position() != monitor.position())
        });
    settings.edge_monitor = secondary
        .as_ref()
        .and_then(|monitor| monitor.name().cloned());
    window(app, move |app| windows::save_panel_settings(app, settings)).await?;
    let start = Instant::now();
    panel_ui_event(app, "panel", ".panel-edge-toggle", "const r=node.getBoundingClientRect();if(Math.abs(r.right-innerWidth)>1||Math.abs(r.top+r.height/2-innerHeight/2)>1)return false;node.click()").await?;
    until(
        || {
            Ok(app.get_webview_window("panel").is_none()
                && app
                    .get_webview_window("edge")
                    .is_some_and(|w| w.is_visible().unwrap_or(false)))
        },
        10,
    )
    .await?;
    let out_ms = start.elapsed().as_millis();
    if let Some(monitor) = &secondary {
        let edge = app.get_webview_window("edge").ok_or("缺少侧边挂件")?;
        let rect = &crate::desktop_native::describe(&edge)["rect"];
        let area = monitor.work_area();
        check(
            report,
            "edge-returns-to-secondary-monitor",
            rect["left"]
                .as_i64()
                .zip(rect["width"].as_i64())
                .is_some_and(|(left, width)| {
                    left + width == i64::from(area.position.x) + i64::from(area.size.width)
                }),
            json!({"rect":rect,"monitor":monitor.name()}),
        )?;
    }
    check(
        report,
        "panel-slide-out-releases-its-session",
        app.get_webview_window("panel").is_none() && session_count(app, &clock) == 0,
        json!({"configuredMs":150,"operationMs":out_ms,"toggleAtRightCenter":true}),
    )?;
    let edge_hits = app.state::<Core>().edge_hits.load(Ordering::Relaxed);
    let start = Instant::now();
    panel_ui_event(
        app,
        "edge",
        ".edge",
        "const r=node.getBoundingClientRect();if(Math.abs(r.right-innerWidth)>1||Math.abs(r.top+r.height/2-innerHeight/2)>1)return false;node.click()",
    )
    .await?;
    until(
        || {
            Ok(session_count(app, &clock) == 1
                && app.state::<Core>().edge_hits.load(Ordering::Relaxed) == edge_hits + 1)
        },
        15,
    )
    .await?;
    let in_ms = start.elapsed().as_millis();
    if let Some(monitor) = &secondary {
        let panel = app.get_webview_window("panel").ok_or("缺少侧边面板")?;
        let rect = &crate::desktop_native::describe(&panel)["rect"];
        let area = monitor.work_area();
        check(
            report,
            "panel-opens-on-secondary-work-area",
            rect["left"]
                .as_i64()
                .zip(rect["width"].as_i64())
                .is_some_and(|(left, width)| {
                    left + width == i64::from(area.position.x) + i64::from(area.size.width)
                })
                && rect["top"] == area.position.y
                && rect["height"] == area.size.height,
            json!({"rect":rect,"monitor":monitor.name()}),
        )?;
    }
    check(
        report,
        "panel-slide-in-restores-single-session-and-layout",
        app.state::<Core>().store.panel_layouts()?[&clock]
            == serde_json::to_value(layout).map_err(err)?
            && app.state::<Core>().edge_hits.load(Ordering::Relaxed) == edge_hits + 1
            && app.get_webview_window("panel").is_some(),
        json!({"configuredMs":150,"operationMs":in_ms,"layout":layout}),
    )?;
    let browser = app.get_webview_window("panel").ok_or("缺少面板窗口")?;
    #[cfg(windows)]
    let original_handle = crate::desktop_native::handle(&browser)?;
    let scene = window(app, |app| {
        windows::set_panel_locked(app, true)?;
        let scene = windows::panel_scene();
        windows::dismiss_from_outside(app, scene)?;
        Ok(scene)
    })
    .await?;
    #[cfg(windows)]
    {
        use windows_sys::Win32::UI::WindowsAndMessaging::{
            SetWindowPos, HWND_TOPMOST, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE,
        };
        crate::desktop_native::check_panel_desktop_slot(&browser)?;
        let moved = unsafe {
            SetWindowPos(
                original_handle as _,
                HWND_TOPMOST,
                0,
                0,
                0,
                0,
                SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE,
            )
        };
        if moved == 0 {
            return Err(format!(
                "测试面板层级保护失败：{}",
                std::io::Error::last_os_error()
            ));
        }
        crate::desktop_native::check_panel_desktop_slot(&browser)?;
    }
    check(
        report,
        "locked-outside-click-lowers-without-unmounting",
        !windows::scene_is_foreground(windows::panel_scene())
            && session_count(app, &clock) == 1
            && app
                .get_webview_window("edge")
                .is_some_and(|edge| edge.is_visible().unwrap_or(false)),
        json!({"desktopSlotChecked": cfg!(windows),"realMouseVerified":false}),
    )?;
    let ignored_hover = window(app, |app| {
        if windows::show_panel_on_hover(app)? {
            return Err("悬停不应提起置底面板".into());
        }
        Ok(())
    })
    .await;
    ignored_hover?;
    panel_ui_event(app, "edge", ".edge", "node.click()").await?;
    until(
        || Ok(windows::scene_is_foreground(windows::panel_scene())),
        10,
    )
    .await?;
    #[cfg(windows)]
    crate::desktop_native::check_attachment(&browser, true)?;
    window(app, move |app| windows::dismiss_from_outside(app, scene)).await?;
    #[cfg(windows)]
    check(
        report,
        "click-raises-same-panel-and-rejects-stale-click",
        crate::desktop_native::handle(&app.get_webview_window("panel").ok_or("面板被旧点击收起")?)?
            == original_handle
            && windows::scene_is_foreground(windows::panel_scene())
            && session_count(app, &clock) == 1,
        Value::Null,
    )?;
    panel_ui_event(app, "panel", ".edge", "node.click()").await?;
    until(
        || {
            Ok(!windows::scene_is_foreground(windows::panel_scene())
                && app.get_webview_window("panel").is_some())
        },
        10,
    )
    .await?;
    window(app, |app| windows::set_panel_locked(app, false)).await?;
    check(
        report,
        "unlock-raises-lowered-panel-without-unmounting",
        windows::scene_is_foreground(windows::panel_scene())
            && app.get_webview_window("panel").is_some()
            && session_count(app, &clock) == 1,
        Value::Null,
    )?;
    let settings = windows::instance(app, &clock)?["settings"].clone();
    panel_ui_event(app, "panel", ".surface-chrome", "const labels=[...node.querySelectorAll('.surface-toolbar button')].map(button=>button.getAttribute('aria-label'));if(labels.join('|')!=='放回桌面|隐藏组件|移动到分组|删除实例|更多功能')return false").await?;
    check(
        report,
        "panel-titlebar-exposes-transfer-hide-group-delete-and-more",
        true,
        Value::Null,
    )?;
    panel_ui_event(
        app,
        "panel",
        ".surface-chrome [aria-label='隐藏组件']",
        "node.click()",
    )
    .await?;
    until(
        || {
            Ok(session_count(app, &clock) == 0
                && windows::instance(app, &clock)?["visible"] == false
                && app.get_webview_window("panel").is_some())
        },
        10,
    )
    .await?;
    check(
        report,
        "panel-eye-hides-widget-and-keeps-config-and-panel-open",
        windows::instance(app, &clock)?["settings"] == settings
            && app.get_webview_window("panel").is_some(),
        Value::Null,
    )?;
    let id = clock.clone();
    window(app, move |app| windows::move_to(app, &id, "desktop")).await?;
    check(
        report,
        "panel-roundtrip-keeps-desktop-geometry-and-single-owner",
        app.state::<Core>()
            .store
            .window_layout(&format!("float-{clock}"))?
            == original
            && session_count(app, &clock) == 1,
        json!({"desktopGeometry":original,"panelLayout":layout}),
    )?;
    let label = format!("float-{clock}");
    panel_ui_event(app, &label, ".widget-surface", "const previous=node.style.width;node.style.width='120px';const bounds=node.getBoundingClientRect(),buttons=[...node.querySelectorAll('.surface-toolbar button')],visible=buttons.filter(button=>button.getBoundingClientRect().width>0),fits=visible.map(button=>button.getAttribute('aria-label')).join('|')==='删除实例|更多功能'&&visible[1].getBoundingClientRect().right<=bounds.right+1;node.style.width=previous;if(!fits)return false").await?;
    check(
        report,
        "desktop-titlebar-moves-actions-into-menu-at-minimum-width",
        true,
        Value::Null,
    )?;
    panel_ui_event(app, &label, ".widget-surface", "const more=node.querySelector('[aria-label=更多功能]');if(!more)return false;node.style.width='120px';more.click()").await?;
    panel_ui_event(app, &label, ".surface-menu", "const labels=[...node.querySelectorAll('button')].map(button=>button.getAttribute('aria-label'));if(!node.getBoundingClientRect().width||labels.join('|')!=='移入面板|置顶|隐藏组件')return false").await?;
    check(
        report,
        "compact-more-menu-exposes-overflow-actions",
        true,
        Value::Null,
    )?;
    panel_ui_event(
        app,
        &label,
        ".widget-surface",
        "node.querySelector('[aria-label=更多功能]').click();node.style.removeProperty('width')",
    )
    .await?;
    panel_ui_event(
        app,
        &label,
        ".surface-chrome [aria-label='删除实例']",
        "node.click()",
    )
    .await?;
    panel_ui_event(
        app,
        &label,
        "[aria-label='删除实例确认']",
        "if(!node.open)return false",
    )
    .await?;
    check(
        report,
        "delete-opens-confirmation-without-changing-instance",
        session_count(app, &clock) == 1 && windows::instance(app, &clock)?["visible"] == true,
        Value::Null,
    )?;
    panel_ui_event(app, &label, "[data-action='cancel-remove']", "node.click()").await?;
    panel_ui_event(
        app,
        &label,
        ".widget-surface",
        "if(document.querySelector('[aria-label=删除实例确认]'))return false",
    )
    .await?;
    check(
        report,
        "cancel-delete-keeps-instance-and-settings",
        session_count(app, &clock) == 1 && windows::instance(app, &clock)?["settings"] == settings,
        Value::Null,
    )?;
    panel_ui_event(
        app,
        &label,
        ".surface-chrome [aria-label='删除实例']",
        "node.click()",
    )
    .await?;
    panel_ui_event(
        app,
        &label,
        "[data-action='confirm-remove']",
        "node.click()",
    )
    .await?;
    until(
        || {
            Ok(app.get_webview_window(&label).is_none()
                && session_count(app, &clock) == 0
                && windows::instance(app, &clock).is_err())
        },
        10,
    )
    .await?;
    check(
        report,
        "desktop-confirmed-delete-removes-instance-and-session",
        windows::instance(app, &clock).is_err(),
        Value::Null,
    )?;
    let panel_clock =
        widgets::create_instance(&app.state::<Core>().store, "local.fixture.surface")?;
    let id = panel_clock.clone();
    window(app, move |app| {
        windows::move_to(app, &id, "panel")?;
        windows::show_panel(app, true)
    })
    .await?;
    panel_ui_event(
        app,
        "panel",
        ".surface-chrome [aria-label='删除实例']",
        "node.click()",
    )
    .await?;
    panel_ui_event(
        app,
        "panel",
        "[data-action='confirm-remove']",
        "node.click()",
    )
    .await?;
    until(
        || {
            Ok(windows::instance(app, &panel_clock).is_err()
                && session_count(app, &panel_clock) == 0)
        },
        10,
    )
    .await?;
    check(
        report,
        "panel-confirmed-delete-removes-instance-and-keeps-panel-open",
        app.get_webview_window("panel").is_some(),
        Value::Null,
    )?;
    panel_ui_event(app, "panel", ".edge", "node.click()").await?;
    until(|| Ok(app.get_webview_window("panel").is_none()), 10).await?;
    let store = &app.state::<Core>().store;
    let first = widgets::create_instance_at(store, "local.fixture.surface", "panel")?;
    let distant = widgets::create_instance_at(store, "local.fixture.surface", "panel")?;
    store.save_panel_layout(
        &first,
        crate::panel::Layout {
            x: 0.,
            y: 0.,
            width: 320.,
            height: 160.,
        },
    )?;
    store.save_panel_layout(
        &distant,
        crate::panel::Layout {
            x: 0.,
            y: 3000.,
            width: 320.,
            height: 160.,
        },
    )?;
    window(app, |app| windows::show_panel(app, false)).await?;
    until(|| Ok(session_count(app, &first) == 1), 10).await?;
    check(
        report,
        "panel-screen-distant-widget-has-no-session",
        session_count(app, &distant) == 0,
        Value::Null,
    )?;
    panel_ui_event(app, "panel", ".panel-scroll", "node.scrollTop=3000").await?;
    until(|| Ok(session_count(app, &distant) == 1), 10).await?;
    window(app, windows::collapse).await?;
    window(app, |app| windows::show_panel(app, false)).await?;
    panel_ui_event(
        app,
        "panel",
        ".panel-scroll",
        "if(node.scrollTop<500)return false",
    )
    .await?;
    until(|| Ok(session_count(app, &distant) == 1), 10).await?;
    check(
        report,
        "panel-scroll-restores-before-choosing-which-widgets-to-load",
        session_count(app, &first) == 0,
        Value::Null,
    )?;
    window(app, |app| {
        windows::set_panel_locked(app, true)?;
        windows::collapse(app)?;
        windows::toggle_locked_panel(app)
    })
    .await?;
    check(
        report,
        "shortcut-unlocks-and-collapses-lowered-panel",
        app.get_webview_window("panel").is_none()
            && store.preference("panel_locked").as_deref() == Some("false")
            && session_count(app, &distant) == 0,
        Value::Null,
    )?;
    window(app, windows::toggle).await?;
    check(
        report,
        "visibility-toggle-opens-and-keeps-panel-unlocked",
        windows::scene_is_foreground(windows::panel_scene())
            && app.get_webview_window("panel").is_some()
            && store.preference("panel_locked").as_deref() == Some("false"),
        Value::Null,
    )?;
    window(app, windows::toggle).await?;
    check(
        report,
        "visibility-toggle-collapses-and-keeps-panel-unlocked",
        app.get_webview_window("panel").is_none()
            && store.preference("panel_locked").as_deref() == Some("false"),
        Value::Null,
    )?;
    window(app, windows::toggle_locked_panel).await?;
    check(
        report,
        "shortcut-opens-and-locks-collapsed-panel",
        windows::scene_is_foreground(windows::panel_scene())
            && app.get_webview_window("panel").is_some()
            && store.preference("panel_locked").as_deref() == Some("true"),
        Value::Null,
    )?;
    window(app, windows::toggle).await?;
    check(
        report,
        "visibility-toggle-lowers-and-keeps-panel-locked",
        !windows::scene_is_foreground(windows::panel_scene())
            && app.get_webview_window("panel").is_some()
            && store.preference("panel_locked").as_deref() == Some("true"),
        Value::Null,
    )?;
    window(app, windows::toggle).await?;
    check(
        report,
        "visibility-toggle-raises-and-keeps-panel-locked",
        windows::scene_is_foreground(windows::panel_scene())
            && app.get_webview_window("panel").is_some()
            && store.preference("panel_locked").as_deref() == Some("true"),
        Value::Null,
    )?;
    #[cfg(windows)]
    {
        use windows_sys::Win32::UI::WindowsAndMessaging::{
            SetWindowPos, HWND_NOTOPMOST, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE,
        };
        let panel = app.get_webview_window("panel").ok_or("缺少面板窗口")?;
        let handle = crate::desktop_native::handle(&panel)?;
        let scene = windows::panel_scene();
        let id = distant.clone();
        until(|| Ok(session_count(app, &id) == 1), 10).await?;
        let drop_native_topmost = move |app: &AppHandle| -> AppResult<()> {
            // 模拟 Windows 取消原生置顶，但应用的面板展示意图仍为前台。
            if unsafe {
                SetWindowPos(
                    handle as _,
                    HWND_NOTOPMOST,
                    0,
                    0,
                    0,
                    0,
                    SWP_NOACTIVATE | SWP_NOMOVE | SWP_NOSIZE,
                )
            } == 0
            {
                return Err(format!(
                    "无法模拟面板丢失置顶：{}",
                    std::io::Error::last_os_error()
                ));
            }
            let panel = app.get_webview_window("panel").ok_or("缺少面板窗口")?;
            if crate::desktop_native::describe(&panel)["topmost"] != false {
                return Err("测试未成功取消面板的原生置顶".into());
            }
            Ok(())
        };
        for (name, action) in [
            (
                "foreground-panel-recovers-lost-native-topmost",
                windows::monitor_changes as fn(&AppHandle) -> AppResult<()>,
            ),
            (
                "tray-toggle-restores-locked-panel-after-losing-topmost",
                windows::toggle,
            ),
        ] {
            window(app, move |app| {
                drop_native_topmost(app)?;
                action(app)
            })
            .await?;
            crate::desktop_native::check_attachment(&panel, true)?;
            check(
                report,
                name,
                windows::panel_scene() == scene
                    && app
                        .get_webview_window("panel")
                        .and_then(|w| crate::desktop_native::handle(&w).ok())
                        == Some(handle)
                    && session_count(app, &distant) == 1
                    && store.preference("panel_locked").as_deref() == Some("true"),
                Value::Null,
            )?;
        }
    }
    window(app, windows::destroy_views).await?;
    report["status"] = json!("passed");
    report["scope"] = json!("isolated-native-panel-lifecycle; no real mouse input, no installation, no updater installation");
    save(c, report)?;
    app.state::<Core>().quitting.store(true, Ordering::Relaxed);
    app.exit(0);
    Ok(())
}
fn widgetjs_storage(app: &AppHandle, id: &str) -> AppResult<Value> {
    // 管理快照有意不暴露实例存储，验收只读取本次隔离库的指定实例。
    let text: String = app
        .state::<Core>()
        .store
        .db
        .lock()
        .map_err(err)?
        .query_row(
            "SELECT storage FROM widget_instances WHERE id=?1",
            [id],
            |row| row.get(0),
        )
        .map_err(err)?;
    serde_json::from_str(&text).map_err(err)
}
fn widgetjs_saved_state(app: &AppHandle, id: &str) -> AppResult<Value> {
    let instance = windows::instance(app, id)?;
    let mut value = json!({"settings":instance["settings"]});
    if instance["packageId"] == "local.souldesk.widgetjs.note"
        || instance["packageId"] == "local.souldesk.widgetjs.sticker"
        || instance["packageId"] == "local.souldesk.widgetjs.server"
    {
        let mut storage = widgetjs_storage(app, id)?;
        storage
            .as_object_mut()
            .ok_or("组件存储无效")?
            .remove("verification");
        value["storage"] = storage;
    }
    if instance["packageId"] == "local.souldesk.widgetjs.photo" {
        let grant: String = app
            .state::<Core>()
            .store
            .db
            .lock()
            .map_err(err)?
            .query_row(
                "SELECT value FROM app_settings WHERE key=?1",
                [format!("media_directory:{id}")],
                |row| row.get(0),
            )
            .map_err(err)?;
        value["mediaDirectory"] = serde_json::from_str::<Value>(&grant).map_err(err)?;
    }
    if instance["packageId"] == "local.souldesk.widgetjs.pomodoro" {
        // 番茄钟设置和场景属于核心，空通用设置不能证明实例相同或已恢复。
        let mut focus = crate::pomodoro::read(&app.state::<Core>().store, id, now_ms())?;
        focus
            .as_object_mut()
            .ok_or("番茄钟快照无效")?
            .remove("sampledAt");
        value["pomodoro"] = focus;
    }
    if instance["packageId"] == "local.souldesk.widgetjs.water-reminder" {
        value["water"] = widgetjs_water_data(&app.state::<Core>().store, id)?;
    }
    if instance["packageId"] == "local.souldesk.widgetjs.labor" {
        value["labor"] = widgetjs_labor_state(&app.state::<Core>().store, id)?;
    }
    Ok(value)
}
async fn execute_widgetjs(app: &AppHandle, c: &Config, report: &mut Value) -> AppResult<()> {
    let content_upgrade_from = std::env::args().find_map(|arg| {
        arg.strip_prefix("--widgetjs-content-upgrade-from=")
            .map(|path| (PathBuf::from(path), false))
            .or_else(|| {
                arg.strip_prefix("--widgetjs-audit-upgrade-from=")
                    .map(|path| (PathBuf::from(path), true))
            })
    });
    if let Some((from, audit_closeout)) = content_upgrade_from {
        return execute_permission_upgrades(app, c, report, from, audit_closeout).await;
    }
    if std::env::args().any(|arg| arg == "--widgetjs-check-package=assets") {
        return execute_asset_permissions(app, c, report).await;
    }
    if std::env::args().any(|arg| arg == "--widgetjs-check-package=convert-files") {
        return execute_widgetjs_convert_files(app, c, report).await;
    }
    if std::env::args().any(|arg| arg == "--widgetjs-check-package=preview-all") {
        return execute_widgetjs_previews(app, c, report).await;
    }
    if c.market_check() {
        if let Some(port) = c.market_recovery_proxy() {
            return market_view::execute_real_recovery(app, c, report, port).await;
        }
        if c.market_view_fixture().is_some() {
            return market_view::execute(app, c, report).await;
        }
        if c.panel_reuse().is_some() {
            return market_view::execute_live_residency(app, c, report).await;
        }
        return execute_market_panel(app, c, report).await;
    }
    let core = app.state::<Core>();
    let mut seed: Value =
        serde_json::from_slice(&std::fs::read(c.root.join("seed.json")).map_err(err)?)
            .map_err(err)?;
    let expected: Value = if c.mode == "widgetjs-resume" {
        serde_json::from_slice(&std::fs::read(c.root.join("expected.json")).map_err(err)?)
            .map_err(err)?
    } else {
        json!({})
    };
    if c.mode == "widgetjs" {
        window(app, |app| windows::show_panel(app, false)).await?;
        let selected_package = std::env::args().find_map(|arg| {
            arg.strip_prefix("--widgetjs-check-package=")
                .map(str::to_owned)
        });
        if selected_package.as_ref().is_some_and(|name| {
            ![
                "time-progress",
                "wave-progress",
                "clock",
                "flip-clock",
                "glitch-clock",
                "mickey-clock",
                "text-clock",
                "deadline",
                "calendar",
                "countdown",
                "countdown-list",
                "birthday-list",
                "todo",
                "calendar-large",
                "pomodoro",
                "note",
                "forex",
                "energy-label",
                "base-panel",
                "convert",
                "photo",
                "sticker",
                "water-reminder",
                "labor",
                "server",
                "hotspots",
                "coins",
            ]
            .contains(&name.as_str())
        }) {
            return Err("未提供该组件的受控表单检查".into());
        }
        for package in presets::catalog()?
            .iter()
            .filter_map(|(p, _)| p["id"].as_str())
            .filter(|id| id.starts_with("local.souldesk.widgetjs."))
            .filter(|id| {
                selected_package.as_ref().is_none_or(|name| {
                    if name == "hotspots" {
                        return id.starts_with("local.souldesk.widgetjs.hotspot-");
                    }
                    if name == "coins" {
                        return [
                            "local.souldesk.widgetjs.coin-small",
                            "local.souldesk.widgetjs.coin-medium",
                        ]
                        .contains(id);
                    }
                    id.strip_prefix("local.souldesk.widgetjs.") == Some(name.as_str())
                })
            })
            // 默认仍为原8项；新增组件需显式选择，不扩大历史整批检查的范围。
            .filter(|id| {
                if id.starts_with("local.souldesk.widgetjs.hotspot-") {
                    return selected_package.as_deref() == Some("hotspots");
                }
                if [
                    "local.souldesk.widgetjs.coin-small",
                    "local.souldesk.widgetjs.coin-medium",
                ]
                .contains(id)
                {
                    return selected_package.as_deref() == Some("coins");
                }
                if [
                    "deadline",
                    "calendar",
                    "countdown",
                    "countdown-list",
                    "birthday-list",
                    "todo",
                    "calendar-large",
                    "pomodoro",
                    "note",
                    "forex",
                    "energy-label",
                    "base-panel",
                    "convert",
                    "photo",
                    "sticker",
                    "water-reminder",
                    "labor",
                    "server",
                ]
                .iter()
                .any(|name| id.strip_prefix("local.souldesk.widgetjs.") == Some(name))
                {
                    return id.strip_prefix("local.souldesk.widgetjs.")
                        == selected_package.as_deref();
                }
                [
                    "time-progress",
                    "wave-progress",
                    "clock",
                    "flip-clock",
                    "glitch-clock",
                    "mickey-clock",
                    "text-clock",
                ]
                .iter()
                .any(|name| id.strip_prefix("local.souldesk.widgetjs.") == Some(name))
            })
            .map(str::to_owned)
        {
            let mut ids = Vec::new();
            install_external_fixture(app, &package).await?;
            // 安装经真实隐藏 WebView 试加载，再创建业务实例。
            for _ in 0..2 {
                let id = crate::create_instance(app.clone(), package.clone()).await?;
                if package == "local.souldesk.widgetjs.photo" {
                    prepare_widgetjs_photo_fixture(&core.store, c, &id)?;
                }
                if package == "local.souldesk.widgetjs.server" {
                    let raw = std::env::args()
                        .find_map(|arg| {
                            arg.strip_prefix("--widgetjs-server-url=")
                                .map(str::to_owned)
                        })
                        .ok_or("缺少回环验收服务地址")?;
                    let url = url::Url::parse(&raw).map_err(err)?;
                    if url.scheme() != "http"
                        || url.host_str() != Some("127.0.0.1")
                        || url.port().is_none()
                        || url.path() != "/"
                        || !url.username().is_empty()
                        || url.password().is_some()
                        || url.query().is_some()
                        || url.fragment().is_some()
                    {
                        return Err("服务器验收只接受本次回环夹具".into());
                    }
                    let fixture = json!({"version":1,"servers":[],"master":{"url":"","token":""},"verification":{"fixtureUrl":raw}});
                    core.store
                        .db
                        .lock()
                        .map_err(err)?
                        .execute(
                            "UPDATE widget_instances SET storage=?1 WHERE id=?2",
                            rusqlite::params![fixture.to_string(), id],
                        )
                        .map_err(err)?;
                }
                ids.push(id);
            }
            seed[&package] = json!(ids);
        }
        std::fs::write(
            c.root.join("seed.json"),
            serde_json::to_vec_pretty(&seed).map_err(err)?,
        )
        .map_err(err)?;
        report["selectedPackages"] = json!(seed.as_object().unwrap().keys().collect::<Vec<_>>());
    }
    if c.mode == "widgetjs" {
        if let Some(ids) = seed.get("local.souldesk.widgetjs.coin-medium") {
            verify_widgetjs_coin_sharing(app, ids, report).await?;
        }
    }
    for (package, ids) in seed.as_object().ok_or("组件验收清单无效")? {
        let ids = ids.as_array().ok_or("组件实例清单无效")?;
        for id in ids {
            let id = id.as_str().ok_or("实例标识无效")?.to_owned();
            until(
                || Ok(widgetjs_storage(app, &id)?["verification"]["uiVerified"] == true),
                if package.ends_with(".coin-small") || package.ends_with(".coin-medium") {
                    45
                } else {
                    20
                },
            )
            .await?;
            let value = windows::instance(app, &id)?;
            let storage = widgetjs_storage(app, &id)?;
            let result = &storage["verification"];
            check(
                report,
                "ported-widget-real-ui-save-and-css",
                result["uiVerified"] == true
                    && result["stylesLoaded"] == true
                    && result["invalidSaveRejected"] == true
                    && (result["savedLabel"]
                        .as_str()
                        .is_some_and(|s| s.contains(&id[..8]))
                        || result["configurationSaved"] == true
                            && (result["imagesLoaded"] == true
                                || result["businessStateVerified"] == true)),
                json!({"package":package,"instance":id,"result":result,"settings":value["settings"]}),
            )?;
            if c.mode == "widgetjs-resume" {
                until(
                    || {
                        Ok(widgetjs_storage(app, &id)?["verification"]["runtimeLoads"]
                            .as_u64()
                            .unwrap_or(0)
                            > expected[&id]["runtimeLoads"].as_u64().unwrap_or(u64::MAX))
                    },
                    20,
                )
                .await?;
                check(
                    report,
                    "ported-widget-settings-retained-after-process-restart",
                    widgetjs_saved_state(app, &id)? == expected[&id]["savedState"],
                    json!({"package":package,"instance":id,"savedState":widgetjs_saved_state(app,&id)?,"expected":expected[&id]}),
                )?;
                continue;
            }
            if package == "local.souldesk.widgetjs.convert" {
                // 只调整隔离夹具：UUID首位可能相同，不能拿随机宽度证明实例独立。
                // 原UI编解码检查完成后，经各自正式会话写入48/49，再由真实页面重建及重启复核。
                let index = ids
                    .iter()
                    .position(|item| item.as_str() == Some(id.as_str()))
                    .ok_or("图片验收实例不在本次清单中")?;
                let width = 48 + index;
                let (token, label) = core
                    .sessions
                    .0
                    .lock()
                    .map_err(err)?
                    .iter()
                    .find(|(_, session)| session.instance == id && session.preview.is_none())
                    .map(|(token, session)| (token.clone(), session.window.clone()))
                    .ok_or("图片验收缺少当前实例的正式会话")?;
                let mut settings = value["settings"].clone();
                settings["width"] = json!(width);
                widgets::gateway(
                    &core.store,
                    &core.sessions,
                    &label,
                    &token,
                    "settings.update",
                    settings,
                )?;
                let mut fixture = storage.clone();
                fixture["verification"]["testWidth"] = json!(width);
                widgets::gateway(
                    &core.store,
                    &core.sessions,
                    &label,
                    &token,
                    "storage.set",
                    fixture,
                )?;
                check(
                    report,
                    "convert-deterministic-fixture-width-saved",
                    windows::instance(app, &id)?["settings"]["width"] == width,
                    json!({"instance":id,"width":width,"via":"formal-instance-session","componentPackageUnchanged":true}),
                )?;
            }
            let old_loads = result["runtimeLoads"].as_u64().unwrap_or(0);
            let saved_state = widgetjs_saved_state(app, &id)?;
            let moved = id.clone();
            window(app, move |app| windows::move_to(app, &moved, "panel")).await?;
            let moved = id.clone();
            window(app, move |app| windows::move_to(app, &moved, "desktop")).await?;
            until(
                || {
                    Ok(widgetjs_storage(app, &id)?["verification"]["runtimeLoads"]
                        .as_u64()
                        .unwrap_or(0)
                        > old_loads)
                },
                20,
            )
            .await?;
            check(
                report,
                "ported-widget-panel-roundtrip-retains-settings",
                session_count(app, &id) == 1
                    && widgetjs_saved_state(app, &id)? == saved_state
                    && (package != "local.souldesk.widgetjs.convert"
                        || widgetjs_storage(app, &id)?["verification"]["uiVerified"] == true),
                json!({"package":package,"instance":id}),
            )?;
        }
        let first = widgetjs_saved_state(app, ids[0].as_str().unwrap())?;
        let second = widgetjs_saved_state(app, ids[1].as_str().unwrap())?;
        check(
            report,
            "ported-widget-two-instances-save-independently",
            first != second,
            json!({"package":package,"first":first,"second":second}),
        )?;
    }
    if c.mode == "widgetjs" {
        if let Some(ids) = seed.get("local.souldesk.widgetjs.water-reminder") {
            verify_widgetjs_water_background(app, ids, report).await?;
        }
        if let Some(ids) = seed.get("local.souldesk.widgetjs.labor") {
            verify_widgetjs_labor_background(app, ids, report).await?;
        }
    }
    if c.mode == "widgetjs" {
        let mut expected = json!({});
        for ids in seed.as_object().unwrap().values() {
            for id in ids.as_array().unwrap() {
                let id = id.as_str().unwrap();
                expected[id] = json!({"savedState":widgetjs_saved_state(app,id)?,
                    "runtimeLoads":widgetjs_storage(app,id)?["verification"]["runtimeLoads"]});
            }
        }
        std::fs::write(
            c.root.join("expected.json"),
            serde_json::to_vec_pretty(&expected).map_err(err)?,
        )
        .map_err(err)?;
    }
    window(app, windows::destroy_views).await?;
    if seed.get("local.souldesk.widgetjs.coin-medium").is_some() {
        until(|| Ok(core.coin_live.diagnostics()?["ownerCount"] == 0), 5).await?;
        check(
            report,
            "coin-all-hidden-views-release-live-connections",
            core.coin_live.diagnostics()?["connections"]
                .as_array()
                .is_some_and(|v| v.is_empty()),
            core.coin_live.diagnostics()?,
        )?;
    }
    check(
        report,
        "ported-widget-hidden-views-release-all-sessions",
        core.sessions.0.lock().map_err(err)?.is_empty()
            && core.trials.lock().map_err(err)?.is_empty(),
        json!({"normalDatabaseOpened":false,"syntheticInteraction":true}),
    )?;
    report["status"] = json!(if c.mode == "widgetjs" {
        "restart-ready"
    } else {
        "passed"
    });
    report["scope"] = json!("isolated-production-host-and-WebView; programmatic form interaction; no normal database or installation; no manual visual acceptance");
    if c.mode == "widgetjs" {
        // 资源回收检查调用了隐藏全部；下一阶段要验证退出前可见场景的启动恢复，
        // 不能把测试清理产生的隐藏偏好当作用户主动隐藏。
        core.store.save_preference("hidden_all", "false")?;
    }
    save(c, report)?;
    window(app, windows::quit).await?;
    Ok(())
}

async fn verify_widgetjs_coin_sharing(
    app: &AppHandle,
    ids: &Value,
    report: &mut Value,
) -> AppResult<()> {
    let ids = ids.as_array().ok_or("网页币种实例清单无效")?;
    let first = ids[0].as_str().ok_or("币种实例无效")?.to_owned();
    let second = ids[1].as_str().ok_or("币种实例无效")?.to_owned();
    for id in [&first, &second] {
        until(
            || Ok(widgetjs_storage(app, id)?["verification"]["uiVerified"] == true),
            45,
        )
        .await?;
    }
    let core = app.state::<Core>();
    until(|| Ok(core.coin_live.diagnostics()?["ownerCount"] == 2), 5).await?;
    let before = core.coin_live.diagnostics()?;
    let connection_id = before["connections"][0]["connectionId"].clone();
    check(
        report,
        "coin-same-network-instances-share-one-live-connection",
        before["connections"]
            .as_array()
            .is_some_and(|v| v.len() == 1)
            && before["connections"][0]["owners"] == 2
            && before["connections"][0]["connection"] == "connected",
        before.clone(),
    )?;
    let hidden = first.clone();
    let hidden_at = now_ms();
    window(app, move |app| windows::hide_instance(app, &hidden)).await?;
    until(|| Ok(core.coin_live.diagnostics()?["ownerCount"] == 1), 5).await?;
    until(
        || {
            Ok(
                core.coin_live.diagnostics()?["connections"][0]["lastReceivedAt"]
                    .as_u64()
                    .unwrap_or(0)
                    > hidden_at,
            )
        },
        10,
    )
    .await?;
    let remaining = core.coin_live.diagnostics()?;
    let snapshot = widgetjs_storage(app, &second)?["verification"]["latestSnapshot"].clone();
    check(
        report,
        "coin-hiding-one-instance-keeps-other-live-owner",
        remaining["connections"]
            .as_array()
            .is_some_and(|v| v.len() == 1)
            && remaining["connections"][0]["connectionId"] == connection_id
            && remaining["connections"][0]["connection"] == "connected"
            && snapshot["displayedCurrencies"].as_u64().unwrap_or(0) > 0,
        json!({"registry":remaining,"remainingInstance":second,"lastViewSnapshot":snapshot,"hiddenAt":hidden_at,"receivedNewDataAfterHiding":true}),
    )?;
    let shown = first.clone();
    window(app, move |app| windows::restore_instance(app, &shown)).await?;
    until(|| Ok(core.coin_live.diagnostics()?["ownerCount"] == 2), 10).await?;
    check(
        report,
        "coin-restored-view-rejoins-surviving-connection",
        core.coin_live.diagnostics()?["connections"][0]["connectionId"] == connection_id,
        core.coin_live.diagnostics()?,
    )?;
    Ok(())
}

fn widgetjs_labor_state(store: &Store, id: &str) -> AppResult<Value> {
    use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine};
    let text: String = store
        .db
        .lock()
        .map_err(err)?
        .query_row(
            "SELECT value FROM app_settings WHERE key=?1",
            [format!("labor.state:{}", URL_SAFE_NO_PAD.encode(id))],
            |row| row.get(0),
        )
        .map_err(err)?;
    serde_json::from_str(&text).map_err(err)
}

fn widgetjs_labor_tag_count(app_id: &str, tag: &str) -> AppResult<u32> {
    #[cfg(windows)]
    {
        use ::windows::{core::HSTRING, UI::Notifications::ToastNotificationManager};
        let history = ToastNotificationManager::History()
            .map_err(err)?
            .GetHistoryWithId(&HSTRING::from(app_id))
            .map_err(err)?;
        let mut count = 0;
        for index in 0..history.Size().map_err(err)? {
            let toast = history.GetAt(index).map_err(err)?;
            if toast.Tag().map_err(err)?.to_string() == tag
                && toast.Group().map_err(err)?.to_string() == crate::labor::NOTIFICATION_GROUP
            {
                count += 1;
            }
        }
        Ok(count)
    }
    #[cfg(not(windows))]
    {
        let _ = (app_id, tag);
        Err("当前平台未实现通知历史验收".into())
    }
}

// 使用正式一秒循环和真实通知接口；只调整这次隔离实例的班次，不修改系统时间。
async fn verify_widgetjs_labor_background(
    app: &AppHandle,
    ids: &Value,
    report: &mut Value,
) -> AppResult<()> {
    let core = app.state::<Core>();
    let ids = ids.as_array().ok_or("打工实例清单无效")?;
    if ids.len() != 2 {
        return Err("打工后台验收需要两个隔离实例".into());
    }
    let first = ids[0].as_str().ok_or("打工实例无效")?;
    let second = ids[1].as_str().ok_or("打工实例无效")?;
    let original = windows::instance(app, first)?["settings"].clone();
    let probe = widgetjs_storage(app, first)?["verification"]["notificationTestSettings"].clone();
    if !probe.is_object() || probe == original {
        return Err("缺少临近下班的隔离测试配置".into());
    }
    let other_before = widgetjs_labor_state(&core.store, second)?;
    window(app, windows::destroy_views).await?;
    let started = now_ms();
    let ticks = core.ticks.load(Ordering::Relaxed);
    core.store
        .db
        .lock()
        .map_err(err)?
        .execute(
            "UPDATE widget_instances SET settings=?1 WHERE id=?2",
            rusqlite::params![probe.to_string(), first],
        )
        .map_err(err)?;
    let mut wait_error = None;
    if let Err(error) = until(
        || {
            let state = widgetjs_labor_state(&core.store, first)?;
            Ok(core.labor.is_idle() && state["delivery"] != "" && state["delivery"] != "sending")
        },
        20,
    )
    .await
    {
        wait_error = Some(error);
    }
    let mut observed = vec![widgetjs_labor_state(&core.store, first)?];
    if wait_error.is_none() {
        for _ in 0..2 {
            if observed.last().unwrap()["delivery"] != "accepted" {
                break;
            }
            let sequence = observed.last().unwrap()["last_sequence"]
                .as_u64()
                .unwrap_or(0);
            if let Err(error) = until(
                || {
                    let state = widgetjs_labor_state(&core.store, first)?;
                    Ok(core.labor.is_idle()
                        && (state["delivery"] != "accepted"
                            || state["last_sequence"].as_u64().unwrap_or(0) > sequence))
                },
                5,
            )
            .await
            {
                wait_error = Some(error);
                break;
            }
            observed.push(widgetjs_labor_state(&core.store, first)?);
        }
    }
    let other_after = widgetjs_labor_state(&core.store, second)?;
    // 只统计本次专属标签及分组，不输出或清除其他实例、正常版的通知。
    let tag = observed[0]["tag"].as_str().unwrap_or("");
    let history_before = widgetjs_labor_tag_count(&app.config().identifier, tag);
    // 即使系统不接受显示或更新，也恢复原班次并清理本次专属标签。
    core.store
        .db
        .lock()
        .map_err(err)?
        .execute(
            "UPDATE widget_instances SET settings=?1 WHERE id=?2",
            rusqlite::params![original.to_string(), first],
        )
        .map_err(err)?;
    let last = observed.last().unwrap();
    let cleanup_key = last["tag"]
        .as_str()
        .filter(|tag| tag.len() == 16 && tag.bytes().all(|v| v.is_ascii_hexdigit()))
        .map(|tag| format!("labor.cleanup:{tag}"));
    let cleanup = if last["delivery"] == "accepted" {
        until(
            || {
                Ok(core.labor.is_idle()
                    && widgetjs_labor_state(&core.store, first)?["delivery"] == "stopped")
            },
            5,
        )
        .await
    } else if let Some(key) = &cleanup_key {
        core.store.save_preference(key, "pending")?;
        until(
            || {
                let count: u32 = core
                    .store
                    .db
                    .lock()
                    .map_err(err)?
                    .query_row(
                        "SELECT count(*) FROM app_settings WHERE key=?1",
                        [key],
                        |row| row.get(0),
                    )
                    .map_err(err)?;
                Ok(count == 0 && core.labor.is_idle())
            },
            5,
        )
        .await
    } else {
        Ok(())
    };
    let cleaned = widgetjs_labor_state(&core.store, first)?;
    let history_removed = until(
        || Ok(widgetjs_labor_tag_count(&app.config().identifier, tag)? == 0),
        5,
    )
    .await;
    let history_after = widgetjs_labor_tag_count(&app.config().identifier, tag);
    let after_ticks = core.ticks.load(Ordering::Relaxed);
    report["laborBackgroundObserved"] = json!({"settingsFixture":probe,"started":started,"ticksBefore":ticks,"ticksAfter":after_ticks,"observed":observed,"waitError":wait_error,"cleanupError":cleanup.as_ref().err(),"cleaned":cleaned,"historyBefore":history_before,"historyAfter":history_after,"historyRemoveError":history_removed.as_ref().err(),"notificationGroup":crate::labor::NOTIFICATION_GROUP,"actualDisplayVerified":false});
    let shown = &observed[0];
    check(
        report,
        "labor-zero-view-notification-request-accepted",
        core.sessions.0.lock().map_err(err)?.is_empty()
            && core.trials.lock().map_err(err)?.is_empty()
            && after_ticks > ticks
            && shown["delivery"] == "accepted"
            && shown["target"]
                .as_u64()
                .is_some_and(|v| v > started && v <= started + 300000),
        json!({"state":shown,"nearShiftFixture":true,"actualDisplayVerified":false}),
    )?;
    let updated = observed.len() == 3
        && observed.iter().all(|v| {
            v["delivery"] == "accepted"
                && v["tag"] == shown["tag"]
                && v["target"] == shown["target"]
                && v["sent"] == shown["sent"]
        })
        && observed
            .windows(2)
            .all(|pair| pair[1]["last_sequence"].as_u64() > pair[0]["last_sequence"].as_u64());
    check(
        report,
        "labor-live-notification-silently-updated",
        updated && wait_error.is_none(),
        json!({"states":observed,"actualDisplayVerified":false,"waitError":wait_error}),
    )?;
    check(
        report,
        "labor-second-instance-not-affected",
        other_before == other_after,
        json!({"before":other_before,"after":other_after}),
    )?;
    check(
        report,
        "labor-restored-shift-clears-old-notification",
        cleanup.is_ok()
            && history_removed.is_ok()
            && history_before == Ok(1)
            && history_after == Ok(0)
            && cleaned["delivery"] == "stopped"
            && cleaned["error"].is_null()
            && windows::instance(app, first)?["settings"] == original,
        json!({"state":cleaned,"cleanupError":cleanup.err(),"settingsRestored":true,"historyBefore":history_before,"historyAfter":history_after,"historyRemoveError":history_removed.err()}),
    )?;
    Ok(())
}

fn widgetjs_water_data(store: &Store, id: &str) -> AppResult<Value> {
    use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine};
    let encoded = URL_SAFE_NO_PAD.encode(id);
    let db = store.db.lock().map_err(err)?;
    let text: String = db
        .query_row(
            "SELECT value FROM app_settings WHERE key=?1",
            [format!("water.state:{encoded}")],
            |row| row.get(0),
        )
        .map_err(err)?;
    let mut state: Value = serde_json::from_str(&text).map_err(err)?;
    // 服务运行标识每次启动都会变化，不能作为业务数据恢复的比较项。
    state
        .as_object_mut()
        .ok_or("喝水后台状态无效")?
        .remove("run_id");
    let prefix = format!("water.history:{encoded}:");
    let mut query = db
        .prepare(
            "SELECT key,value FROM app_settings WHERE substr(key,1,length(?1))=?1 ORDER BY key",
        )
        .map_err(err)?;
    let rows = query
        .query_map([&prefix], |row| {
            Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
        })
        .map_err(err)?
        .collect::<Result<Vec<_>, _>>()
        .map_err(err)?;
    let mut history = json!({});
    for (key, value) in rows {
        history[&key[prefix.len()..]] = serde_json::from_str(&value).map_err(err)?;
    }
    Ok(json!({"state":state,"history":history}))
}

// 仅操作当前隔离实例；预置到期时间后等待正式的一秒后台循环，不直接调用调度器。
async fn verify_widgetjs_water_background(
    app: &AppHandle,
    ids: &Value,
    report: &mut Value,
) -> AppResult<()> {
    use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine};
    let core = app.state::<Core>();
    let ids = ids.as_array().ok_or("喝水实例清单无效")?;
    if ids.len() != 2 {
        return Err("喝水后台验收需要两个隔离实例".into());
    }
    let first = ids[0].as_str().ok_or("喝水实例无效")?;
    let second = ids[1].as_str().ok_or("喝水实例无效")?;
    let original = [
        windows::instance(app, first)?["settings"].clone(),
        windows::instance(app, second)?["settings"].clone(),
    ];
    if original.iter().any(|v| v["enableReminder"] != false) {
        return Err("后台验收前应先关闭两个实例的提醒".into());
    }
    window(app, windows::destroy_views).await?;
    let started = now_ms();
    let seeded_last_at = started.saturating_sub(5 * 60000);
    let ticks = core.ticks.load(Ordering::Relaxed);
    {
        let mut db = core.store.db.lock().map_err(err)?;
        let tx = db.transaction().map_err(err)?;
        for (index, id) in [first, second].iter().enumerate() {
            let key = format!("water.state:{}", URL_SAFE_NO_PAD.encode(id));
            let text: String = tx
                .query_row(
                    "SELECT value FROM app_settings WHERE key=?1",
                    [&key],
                    |row| row.get(0),
                )
                .map_err(err)?;
            let mut state: Value = serde_json::from_str(&text).map_err(err)?;
            state["last_at"] = json!(seeded_last_at);
            state["pending"] = Value::Null;
            state["delivery"] = json!("");
            state["error"] = Value::Null;
            let mut settings = original[index].clone();
            settings["enableReminder"] = json!(index == 0);
            settings["interval"] = json!(5);
            settings["targetCup"] = json!(20);
            tx.execute(
                "UPDATE app_settings SET value=?1 WHERE key=?2",
                rusqlite::params![state.to_string(), key],
            )
            .map_err(err)?;
            tx.execute(
                "UPDATE widget_instances SET settings=?1 WHERE id=?2",
                rusqlite::params![settings.to_string(), id],
            )
            .map_err(err)?;
        }
        tx.commit().map_err(err)?;
    }
    let restore = || -> AppResult<()> {
        let db = core.store.db.lock().map_err(err)?;
        for (index, id) in [first, second].iter().enumerate() {
            db.execute(
                "UPDATE widget_instances SET settings=?1 WHERE id=?2",
                rusqlite::params![original[index].to_string(), id],
            )
            .map_err(err)?;
        }
        Ok(())
    };
    let delivered = until(
        || {
            Ok(matches!(
                widgetjs_water_data(&core.store, first)?["state"]["delivery"].as_str(),
                Some("accepted" | "failed")
            ))
        },
        20,
    )
    .await;
    if let Err(error) = delivered {
        restore()?;
        return Err(error);
    }
    let after = widgetjs_water_data(&core.store, first)?;
    let disabled = widgetjs_water_data(&core.store, second)?;
    let after_ticks = core.ticks.load(Ordering::Relaxed);
    let waited = until(
        || Ok(core.ticks.load(Ordering::Relaxed) >= after_ticks + 2),
        5,
    )
    .await;
    if let Err(error) = waited {
        restore()?;
        return Err(error);
    }
    let repeated = widgetjs_water_data(&core.store, first)?;
    let disabled_again = widgetjs_water_data(&core.store, second)?;
    restore()?;
    until(
        || {
            Ok(
                widgetjs_water_data(&core.store, first)?["state"]["pending"].is_null()
                    && widgetjs_water_data(&core.store, second)?["state"]["pending"].is_null(),
            )
        },
        5,
    )
    .await?;
    check(
        report,
        "water-background-scheduler-with-no-views",
        core.sessions.0.lock().map_err(err)?.is_empty()
            && core.trials.lock().map_err(err)?.is_empty()
            && after_ticks > ticks
            && after["state"]["last_at"]
                .as_u64()
                .is_some_and(|v| v >= started),
        json!({"seededDueTime":true,"seededLastAt":seeded_last_at,"started":started,"ticksBefore":ticks,"ticksAfter":after_ticks,"state":after}),
    )?;
    check(
        report,
        "water-system-notification-request-accepted",
        after["state"]["delivery"] == "accepted",
        json!({"delivery":after["state"]["delivery"],"error":after["state"]["error"],"actualDisplayVerified":false,"actualButtonVerified":false}),
    )?;
    check(
        report,
        "water-disabled-instance-does-not-notify",
        disabled["state"]["last_at"] == seeded_last_at
            && disabled["state"]["delivery"] == ""
            && disabled["state"]["pending"].is_null()
            && disabled == disabled_again,
        json!({"state":disabled}),
    )?;
    check(
        report,
        "water-background-notification-not-repeated",
        after["state"]["pending"]["id"]
            .as_str()
            .is_some_and(|v| !v.is_empty())
            && after == repeated,
        json!({"first":after,"afterTwoMoreCoreTicks":repeated,"settingsRestored":true}),
    )?;
    Ok(())
}

// 仅显式隔离验收使用项目生成图片及测试目录授权，不测试或替代文件夹选择。
fn prepare_widgetjs_photo_fixture(store: &Store, c: &Config, id: &str) -> AppResult<()> {
    use base64::Engine;
    let fixtures: Value =
        serde_json::from_str(include_str!("../component-assets/photo-fixture.json"))
            .map_err(err)?;
    let root = c.root.join("photo-fixtures").join(id);
    std::fs::create_dir_all(&root).map_err(err)?;
    for image in fixtures["images"].as_array().ok_or("图片夹具无效")? {
        let name = image["name"].as_str().ok_or("夹具名称无效")?;
        if !["a.png", "b.png"].contains(&name) {
            return Err("夹具名称不在固定清单".into());
        }
        let bytes = base64::engine::general_purpose::STANDARD
            .decode(image["data"].as_str().ok_or("夹具内容无效")?)
            .map_err(err)?;
        std::fs::write(root.join(name), bytes).map_err(err)?;
    }
    std::fs::write(root.join("c-broken.png"), b"invalid-image-fixture").map_err(err)?;
    store.save_preference(&format!("media_directory:{id}"), &json!({"path":root.canonicalize().map_err(err)?,"revision":uuid::Uuid::new_v4().to_string()}).to_string())
}

// 单实例文件流程必须经过原生文件对话框；不给组件增加指定任意路径的接口。
async fn execute_widgetjs_convert_files(
    app: &AppHandle,
    c: &Config,
    report: &mut Value,
) -> AppResult<()> {
    use sha2::{Digest, Sha256};
    let core = app.state::<Core>();
    let id = if c.mode == "widgetjs" {
        let id =
            crate::create_instance(app.clone(), "local.souldesk.widgetjs.convert".into()).await?;
        std::fs::write(
            c.root.join("seed.json"),
            serde_json::to_vec(&json!({"convert":id})).map_err(err)?,
        )
        .map_err(err)?;
        id
    } else {
        let seed: Value =
            serde_json::from_slice(&std::fs::read(c.root.join("seed.json")).map_err(err)?)
                .map_err(err)?;
        seed["convert"].as_str().ok_or("缺少转换实例")?.to_owned()
    };
    report["instance"] = json!(id);
    report["selectedPackages"] = json!(["local.souldesk.widgetjs.convert"]);
    save(c, report)?;
    let shown = id.clone();
    window(app, move |app| {
        windows::show_panel(app, false)?;
        windows::show_instance(app, &shown)
    })
    .await?;
    until(
        || {
            let value = widgetjs_storage(app, &id)?;
            if let Some(error) = value["verification"]["failure"].as_str() {
                return Err(format!("转换文件验收失败：{error}"));
            }
            Ok(value["verification"]["uiVerified"] == true
                && value["verification"]["runtimeLoads"].as_u64().unwrap_or(0)
                    >= if c.mode == "widgetjs" { 1 } else { 2 })
        },
        125,
    )
    .await?;
    let data = widgetjs_storage(app, &id)?;
    let value = &data["verification"];
    check(
        report,
        "convert-real-file-open-decode-and-export",
        value["uiVerified"] == true
            && value["formats"]
                .as_array()
                .is_some_and(|items| items.len() == 5)
            && value["invalidSaveRejected"] == true
            && value["configurationRetained"] == true
            && value["temporaryFilesReset"] == true,
        json!({"instance":id,"result":value,"syntheticFormInteraction":true,"nativeDialogsRequireObservedSelection":true}),
    )?;
    let path = c.root.join("converted_images.zip");
    let metadata = std::fs::metadata(&path).map_err(err)?;
    if !metadata.is_file() || metadata.len() > 32 * 1024 * 1024 {
        return Err("输出ZIP类型或大小不符".into());
    }
    let bytes = std::fs::read(&path).map_err(err)?;
    let digest = format!("{:x}", Sha256::digest(&bytes));
    check(
        report,
        "convert-native-disk-file-matches-browser-output",
        value["outputSha256"].as_str() == Some(&digest)
            && value["outputBytes"].as_u64() == Some(bytes.len() as u64),
        json!({"file":"converted_images.zip","bytes":bytes.len(),"sha256":digest}),
    )?;
    let settings = windows::instance(app, &id)?["settings"].clone();
    if c.mode == "widgetjs" {
        std::fs::write(
            c.root.join("expected.json"),
            serde_json::to_vec(&settings).map_err(err)?,
        )
        .map_err(err)?;
    } else {
        let expected: Value =
            serde_json::from_slice(&std::fs::read(c.root.join("expected.json")).map_err(err)?)
                .map_err(err)?;
        check(
            report,
            "convert-settings-survive-process-restart",
            settings == expected,
            json!({"settings":settings,"expected":expected}),
        )?;
    }
    window(app, windows::destroy_views).await?;
    check(
        report,
        "convert-hidden-views-release-sessions",
        core.sessions.0.lock().map_err(err)?.is_empty()
            && core.trials.lock().map_err(err)?.is_empty(),
        json!({"normalDatabaseOpened":false}),
    )?;
    core.store.save_preference("hidden_all", "false")?;
    report["status"] = json!(if c.mode == "widgetjs" {
        "restart-ready"
    } else {
        "passed"
    });
    report["scope"]=json!("one-converter-real-native-file-dialogs-and-file-output; programmatic-conversion-and-forms; HEIC-unverified; no-normal-data");
    save(c, report)?;
    window(app, windows::quit).await?;
    Ok(())
}

// 使用变更前保存的ZIP，经过正式导入和显式预置升级。两个阶段都只打开隔离库。
async fn execute_permission_upgrades(
    app: &AppHandle,
    c: &Config,
    report: &mut Value,
    from: PathBuf,
    audit_closeout: bool,
) -> AppResult<()> {
    if !from.is_absolute() || !from.is_dir() {
        return Err("权限升级验收需要旧ZIP的绝对目录".into());
    }
    let names = if audit_closeout {
        &[
            "forex",
            "metal",
            "gold",
            "stock-medium",
            "stock-small",
            "coin-small",
            "coin-medium",
            "stock",
            "sticker",
            "excalidraw",
            "convert",
            "mindmap",
            "server",
            "ai-mindmap",
            "ai-mermaid",
            "clipboard",
            "clipboard-search",
        ][..]
    } else {
        &[
            "hotspot-bangumi",
            "hotspot-bilibili-rcmd",
            "hotspot-cls-telegraph",
            "calendar",
            "calendar-large",
            "sticker",
        ][..]
    };
    let legacy = ["content.read", "documents.user", "clipboard.manage"];
    let core = app.state::<Core>();
    let mut seed = json!({});
    let seed_path = c.root.join("seed.json");
    if c.mode == "widgetjs" {
        for &name in names {
            report["currentPackage"] = json!(name);
            save(c, report)?;
            let package = format!("local.souldesk.widgetjs.{name}");
            let old = crate::packages::install(app, &from.join(format!("{name}.zip"))).await?;
            if old.id != package
                || !old
                    .capabilities
                    .iter()
                    .any(|cap| legacy.contains(&cap.as_str()))
            {
                return Err(format!("旧ZIP身份或权限不符：{name}"));
            }
            let old_digest: String = core
                .store
                .db
                .lock()
                .map_err(err)?
                .query_row(
                    "SELECT digest FROM widget_packages WHERE id=?1",
                    [&package],
                    |row| row.get(0),
                )
                .map_err(err)?;
            let old_path = format!("{package}/{old_digest}/{}", old.entry);
            let old_policy = widgets::resource_csp(&core.store, &old_path);
            let id = widgets::create_instance(&core.store, &package)?;
            let mut settings = windows::instance(app, &id)?["settings"].clone();
            if let Some(radius) = settings.get_mut("radius") {
                *radius = json!(13);
            }
            let storage = match name {
                "sticker" => json!({"image":"https://example.invalid/isolated-sticker.png"}),
                "mindmap" => {
                    json!({"version":1,"documents":[{"id":"fixture-document","topic":"隔离旧导图","emoji":"📝","group":"验收","createdAt":1,"updatedAt":2,"mindmap":{"id":"root","name":"隔离旧导图"}}]})
                }
                "server" => {
                    json!({"version":1,"servers":[{"id":"fixture-server","name":"隔离服务器","ip":"127.0.0.1","api":{"url":"","token":"","interval":10}}]})
                }
                "stock" => {
                    json!({"version":1,"stocks":[{"name":"隔离股票","code":"000001","marketId":0,"holdingPrice":"12.30","holdingShares":"200"}]})
                }
                _ => json!({"retainedFixture":{"component":name,"items":[1,2]}}),
            };
            let clipboard = if matches!(name, "clipboard" | "clipboard-search") {
                let saved = crate::clipboard_history::mutate(
                    &core.store,
                    &id,
                    json!({"requestId":uuid::Uuid::new_v4(),"command":{"type":"configure","expectedRevision":0,"captureEnabled":false,"shortcutEnabled":false,"pasteEnabled":false,"shortcut":"Super+Alt+V","historyExpiredHours":24}}),
                )?;
                Some(saved["configRevision"].clone())
            } else {
                None
            };
            core.store
                .db
                .lock()
                .map_err(err)?
                .execute(
                    "UPDATE widget_instances SET settings=?1,storage=?2,visible=0 WHERE id=?3",
                    rusqlite::params![settings.to_string(), storage.to_string(), id],
                )
                .map_err(err)?;
            let before = windows::instance(app, &id)?;
            install_external_fixture(app, &package).await?;
            let snapshot = core.store.snapshot()?;
            let new = snapshot["packages"]
                .as_array()
                .and_then(|packages| packages.iter().find(|row| row["id"] == package))
                .ok_or("升级后未登记组件")?;
            check(
                report,
                "content-real-zip-upgrade-keeps-state-and-old-resource-policy",
                before == windows::instance(app, &id)?
                    && storage == widgetjs_storage(app, &id)?
                    && new["version"] != old.version
                    && widgets::resource_csp(&core.store, &old_path) == old_policy
                    && (clipboard.is_none()
                        || crate::clipboard_history::status(&core.store, &id)?["configRevision"]
                            == clipboard.as_ref().unwrap().clone())
                    && new["capabilities"].as_array().is_some_and(|caps| {
                        !caps
                            .iter()
                            .any(|cap| cap.as_str().is_some_and(|cap| legacy.contains(&cap)))
                    }),
                json!({"package":package,"oldVersion":old.version,"newVersion":new["version"],"instance":id,"oldPolicyRetained":true}),
            )?;
            seed[&id] = json!({"instance":before,"storage":storage,"package":package,"version":new["version"],"clipboardRevision":clipboard});
        }
        std::fs::write(&seed_path, serde_json::to_vec(&seed).map_err(err)?).map_err(err)?;
    } else {
        seed = serde_json::from_slice(&std::fs::read(&seed_path).map_err(err)?).map_err(err)?;
        let packages = core.store.snapshot()?["packages"].clone();
        let items = seed
            .as_object()
            .filter(|items| items.len() == names.len())
            .ok_or("隔离升级种子实例数量不符")?;
        for (id, expected) in items {
            check(
                report,
                "content-upgrade-state-retained-after-restart",
                windows::instance(app, id)? == expected["instance"]
                    && widgetjs_storage(app, id)? == expected["storage"]
                    && (expected["clipboardRevision"].is_null()
                        || crate::clipboard_history::status(&core.store, id)?["configRevision"]
                            == expected["clipboardRevision"])
                    && packages.as_array().is_some_and(|rows| {
                        rows.iter().any(|row| {
                            row["id"] == expected["package"]
                                && row["version"] == expected["version"]
                        })
                    }),
                json!({"instance":id,"package":expected["package"],"version":expected["version"]}),
            )?;
        }
    }
    check(
        report,
        "content-upgrade-trial-sessions-released",
        core.sessions.0.lock().map_err(err)?.is_empty()
            && core.trials.lock().map_err(err)?.is_empty(),
        Value::Null,
    )?;
    report["currentPackage"] = Value::Null;
    report["scope"] = json!("isolated-legacy-ZIP-import-and-preset-upgrade-with-WebView-trials; persisted-state-restart");
    report["status"] = json!(if c.mode == "widgetjs" {
        "restart-ready"
    } else {
        "passed"
    });
    save(c, report)?;
    window(app, windows::quit).await?;
    Ok(())
}

// 仅显式隔离入口运行；探针包走正式安装/隐藏试加载，不进入预置或用户数据库。
async fn execute_asset_permissions(
    app: &AppHandle,
    c: &Config,
    report: &mut Value,
) -> AppResult<()> {
    use crate::asset_permissions::*;
    use std::io::Write;
    let profiles: &[(&str, &[&str])] = &[
        ("closed", &[SCOPED]),
        ("styles", &[SCOPED, STYLES]),
        ("images", &[SCOPED, IMAGES]),
        ("fetch", &[SCOPED, FETCH]),
        ("wasm", &[SCOPED, WASM]),
        ("eval", &[SCOPED, EVAL]),
        ("worker", &[SCOPED, WORKER]),
        ("blob-worker", &[SCOPED, BLOB_WORKER]),
        ("legacy", &["assets.local"]),
    ];
    let mut ids = profiles
        .iter()
        .map(|(name, _)| format!("local.test.assets.{name}"))
        .collect::<Vec<_>>();
    for name in ["excalidraw", "convert", "mindmap", "labor", "server"] {
        ids.push(format!("local.souldesk.widgetjs.{name}"));
    }
    if c.mode == "widgetjs" {
        for (name, capabilities) in profiles {
            let mut manifest: Value =
                serde_json::from_str(include_str!("../../tests/fixtures/surface/manifest.json"))
                    .map_err(err)?;
            manifest["id"] = json!(format!("local.test.assets.{name}"));
            manifest["capabilities"] = json!(capabilities);
            let path = c.root.join(format!("asset-probe-{name}.zip"));
            let mut zip = zip::ZipWriter::new(std::fs::File::create(&path).map_err(err)?);
            let script = format!(
                "const PROBE_CAPABILITIES = {};\n{}",
                json!(capabilities),
                include_str!("asset_permissions_probe.js")
            );
            for (path, body) in [
                ("manifest.json", manifest.to_string()),
                ("dist/index.html", "<!doctype html><html><head><meta charset=\"utf-8\"><script type=\"module\" src=\"./probe.js\"></script></head><body></body></html>".into()),
                ("dist/probe.js", script),
                ("dist/host.js", include_str!("../../sdk/host.js").into()),
                ("dist/probe.json", "{\"ok\":true}".into()),
                ("dist/worker.js", "let evaluated=false;try{evaluated=Function('return 7')()===7}catch{};WebAssembly.compile(new Uint8Array([0,97,115,109,1,0,0,0])).then(()=>postMessage({evaluated,wasm:true}),()=>postMessage({evaluated,wasm:false}));".into()),
            ] {
                zip.start_file(path, zip::write::SimpleFileOptions::default()).map_err(err)?;
                zip.write_all(body.as_bytes()).map_err(err)?;
            }
            zip.finish().map_err(err)?;
            report["currentPackage"] = json!(name);
            save(c, report)?;
            let result = crate::packages::install(app, &path).await;
            check(
                report,
                "asset-permissions-real-webview",
                result.is_ok(),
                json!({"profile":name,"capabilities":capabilities,"error":result.err(),"checks":["eval","wasm","inline-style","style-property","blob-image","same-origin-fetch","local-worker","blob-worker","worker-eval-wasm"]}),
            )?;
        }
        for id in ids
            .iter()
            .filter(|id| id.starts_with("local.souldesk.widgetjs."))
        {
            let result = install_external_fixture(app, id).await;
            check(
                report,
                "asset-migrated-preset-hidden-ready",
                result.is_ok(),
                json!({"id":id,"error":result.err()}),
            )?;
        }
    }
    let core = app.state::<Core>();
    let snapshot = core.store.snapshot()?;
    let packages = snapshot["packages"].as_array().ok_or("组件登记快照无效")?;
    check(
        report,
        "asset-packages-retained",
        packages.len() == ids.len() && ids.iter().all(|id| packages.iter().any(|p| p["id"] == *id)),
        json!({"expected":ids,"actual":packages.len()}),
    )?;
    check(
        report,
        "asset-probes-no-business-instances-or-sessions",
        snapshot["instances"]
            .as_array()
            .is_some_and(|items| items.is_empty())
            && core.sessions.0.lock().map_err(err)?.is_empty()
            && core.trials.lock().map_err(err)?.is_empty(),
        json!({"normalDatabaseOpened":false}),
    )?;
    report["currentPackage"] = Value::Null;
    report["status"] = json!(if c.mode == "widgetjs" {
        "restart-ready"
    } else {
        "passed"
    });
    report["scope"] =
        json!("nine-csp-profiles-and-five-migrated-hidden-previews; no-visual-or-mouse-acceptance");
    save(c, report)?;
    window(app, windows::quit).await?;
    Ok(())
}

// 只覆盖正式包管线和隐藏预览；不创建业务实例、不调用组件的交互验收脚本。
async fn install_external_fixture(app: &AppHandle, id: &str) -> AppResult<()> {
    let bytes = presets::find(id)?.ok_or("缺少隔离验收包")?.archive()?;
    crate::packages::install_verified(app, bytes, None, |_| Ok(())).await?;
    Ok(())
}

async fn execute_market_panel(app: &AppHandle, c: &Config, report: &mut Value) -> AppResult<()> {
    let package = "local.souldesk.market";
    let (_, zip) = presets::catalog()?
        .into_iter()
        .find(|(manifest, _)| manifest["id"] == package)
        .ok_or("缺少行情验收包")?;
    crate::packages::install(app, &zip).await?;
    check(
        report,
        "market-zip-hidden-preview",
        true,
        json!({"package":package,"zip":zip}),
    )?;
    save(c, report)?;
    let core = app.state::<Core>();
    until(|| Ok(app.get_webview_window("edge").is_some()), 8).await?;
    check(
        report,
        "startup-defaults",
        windows::silent_startup(&core.store)
            && app.get_webview_window("main").is_none()
            && app.get_webview_window("panel").is_none()
            && crate::panel_shortcut(&core.store) == "Shift+Space",
        json!({"panelDefault":"Shift+Space","silent":true,"edgeRestored":true}),
    )?;
    crate::set_autostart(app.clone(), None, Some(false)).await?;
    let changed = !windows::silent_startup(&core.store);
    crate::set_autostart(app.clone(), None, Some(true)).await?;
    check(
        report,
        "startup-silent-preference-persists",
        changed && windows::silent_startup(&core.store),
        json!({"writesOnlyIsolatedPreferences":true}),
    )?;
    let id = widgets::create_instance_at(&core.store, package, "desktop")?;
    business::save_watchlist(&core.store, &id, &["BTCUSDT".into()])?;
    let window_label = format!("float-{id}");
    let target = id.clone();
    window(app, move |app| windows::show_instance(app, &target)).await?;
    let session = |label: &str| -> AppResult<Option<String>> {
        Ok(core
            .sessions
            .0
            .lock()
            .map_err(err)?
            .iter()
            .find(|(_, s)| s.instance == id && s.window == label && s.preview.is_none())
            .map(|(token, _)| token.clone()))
    };
    until(|| Ok(session(&window_label)?.is_some()), 15).await?;
    let token = session(&window_label)?.ok_or("行情主组件未建立正式会话")?;
    let request =
        |method: &'static str, args| business::gateway(app, &window_label, &token, method, args);
    let old = request("watchlist.getItems", Value::Null).await?;
    check(
        report,
        "market-formal-session-and-legacy-watchlist",
        old == json!([{"market":"usd_m","symbol":"BTCUSDT"}]),
        old,
    )?;
    let prefs = request(
        "market.preferences",
        json!({"layout":"grid","rangeHours":8,"maPeriods":"7,14,60"}),
    )
    .await?;
    check(
        report,
        "market-layout-range-and-ma-retained",
        prefs["layout"] == "grid" && prefs["rangeHours"] == 8 && prefs["maPeriods"] == "7,14,60",
        prefs,
    )?;
    let target = id.clone();
    window(app, move |app| {
        windows::detail_at(app, &target, "market-chart:usd_m:BTCUSDT")
    })
    .await?;
    let detail_label = format!("detail-{id}");
    until(|| Ok(session(&detail_label)?.is_some()), 15).await?;
    check(
        report,
        "market-kline-dedicated-window",
        session(&detail_label)?.is_some(),
        json!({"window":detail_label}),
    )?;
    save(c, report)?;

    let joined = until(
        || {
            for feed in [&core.business.feed, &core.business.spot] {
                if !feed
                    .state
                    .lock()
                    .map_err(err)?
                    .catalog
                    .iter()
                    .any(|entry| entry.symbol == "BTCUSDT" && entry.status == "TRADING")
                {
                    return Ok(false);
                }
            }
            Ok(true)
        },
        15,
    )
    .await;
    if joined.is_ok() {
        let keys = [
            MarketKey::spot("BTCUSDT"),
            MarketKey::binance("BTCUSDT", PriceKind::Last),
            MarketKey::binance("BTCUSDT", PriceKind::Mark),
        ];
        let ordered = json!([{"market":"spot","symbol":"BTCUSDT","alias":"现货隔离验证"},{"market":"usd_m","symbol":"BTCUSDT"}]);
        let saved = request("watchlist.setItems", ordered.clone()).await?;
        check(
            report,
            "market-spot-and-perpetual-same-symbol",
            saved == ordered,
            saved,
        )?;
        let (spot, perp, mark, oi) = tokio::join!(
            request(
                "market.candles",
                json!({"key":keys[0],"interval":"5m","limit":48})
            ),
            request(
                "market.candles",
                json!({"key":keys[1],"interval":"5m","limit":48})
            ),
            request(
                "market.candles",
                json!({"key":keys[2],"interval":"5m","limit":48})
            ),
            request(
                "market.openInterest",
                json!({"key":keys[1],"interval":"5m","limit":48})
            ),
        );
        let result = |value: AppResult<Value>| match value {
            Ok(response) => {
                json!({"rows":response["rows"].as_array().map(Vec::len),"key":response["key"]})
            }
            Err(error) => json!({"error":error}),
        };
        report["liveHistory"] = json!({"spot":result(spot),"perpetual":result(perp),"mark":result(mark),"openInterest":result(oi)});
        let live = until(
            || {
                Ok(core.business.spot.snapshot()?["quotes"]
                    .as_array()
                    .is_some_and(|quotes| quotes.iter().any(|q| q["quality"] == "fresh"))
                    && core.business.feed.fresh_mark_count()? > 0)
            },
            10,
        )
        .await;
        let spot = core.business.spot.snapshot()?;
        let perpetual = core.business.feed.snapshot()?;
        report["liveQuotes"] = json!({"fresh":live.is_ok(),"spot":{"status":spot["status"],"error":spot["error"]},"perpetual":{"status":perpetual["status"],"error":perpetual["error"],"freshMarkCount":core.business.feed.fresh_mark_count()?}});
    } else {
        let spot = core.business.spot.snapshot()?;
        let perpetual = core.business.feed.snapshot()?;
        report["liveNetwork"] = json!({"online":false,"networkReady":core.business.network_ready.load(Ordering::Acquire),"spot":{"status":spot["status"],"error":spot["error"]},"perpetual":{"status":perpetual["status"],"error":perpetual["error"]}});
    }
    verify_market_alerts(app, &id, report).await?;
    let retained_rules = alert_store::list_rules(&core.store)?;
    let target = id.clone();
    window(app, move |app| {
        if let Some(detail) = app.get_webview_window(&format!("detail-{target}")) {
            detail.destroy().map_err(err)?;
        }
        windows::restore_instance(app, &target)?;
        windows::detail_at(app, &target, "history")
    })
    .await?;
    until(|| Ok(session(&detail_label)?.is_some()), 15).await?;
    let detail = app
        .get_webview_window(&detail_label)
        .ok_or("缺少触发历史窗口")?;
    detail
        .eval(
            r#"{
        const timer = setInterval(() => {
            const settings = document.getElementById('history-settings');
            if (!settings || settings.hidden) return;
            clearInterval(timer);
            const days = document.getElementById('history-days');
            if (days.value !== '3' || !document.getElementById('history-auto').checked) return;
            days.value = '7';
            settings.requestSubmit();
        }, 50);
        setTimeout(() => clearInterval(timer), 5000);
    }"#,
        )
        .map_err(err)?;
    until(
        || Ok(alert_store::history_settings(&core.store, None)?["days"] == 7),
        10,
    )
    .await?;
    detail
        .eval(
            r#"{
        document.getElementById('history-clear').click();
        document.querySelector('dialog[open] .actions button')?.click();
    }"#,
        )
        .map_err(err)?;
    until(
        || Ok(alert_store::list_events(&core.store, 0, 20)?.is_empty()),
        10,
    )
    .await?;
    check(
        report,
        "market-alert-history-retention-and-manual-clear",
        alert_store::list_rules(&core.store)? == retained_rules,
        json!({"defaultDays":3,"savedDays":7,"manualClear":true,"rulesPreserved":true}),
    )?;
    report["status"] = json!("passed");
    report["scope"]=json!("market package, formal chart sessions, deterministic crossings and desktop notification activation; live public API results recorded separately");
    save(c, report)?;
    window(app, windows::quit).await?;
    Ok(())
}

#[cfg(windows)]
async fn verify_market_alerts(
    app: &AppHandle,
    instance: &str,
    report: &mut Value,
) -> AppResult<()> {
    use crate::{
        alert_notice::{activation_event, toast_tag, TOAST_GROUP},
        alerts::{Condition, NotificationChannel, Reason},
        reminder_engine::{Action, Demo, Surface},
        reminder_host::{
            island_surface, notification_settings, IslandCommand, IslandControl, SettingsCommand,
        },
    };
    use ::windows::{
        core::{h, HSTRING},
        UI::Notifications::ToastNotificationManager,
    };

    let core = app.state::<Core>();
    let id = instance.to_owned();
    window(app, move |app| windows::hide_instance(app, &id)).await?;
    let label = format!("detail-{instance}");
    let chart_ready = |page: &str| -> AppResult<bool> {
        let Some(view) = app.get_webview_window(&label) else {
            return Ok(false);
        };
        let correct_page = view
            .url()
            .map_err(err)?
            .query_pairs()
            .any(|(key, value)| key == "page" && value == page);
        let has_session = core
            .sessions
            .0
            .lock()
            .map_err(err)?
            .values()
            .any(|session| {
                session.window == label && session.instance == instance && session.preview.is_none()
            });
        Ok(correct_page && has_session)
    };
    let time = now_ms();
    let mut simulated = alert_store::Engine::default();
    let mut trigger =
        |key: MarketKey, channel: NotificationChannel| -> AppResult<alerts::AlertEvent> {
            let mut rule = Rule {
                key,
                condition: Condition::Cross,
                threshold: "9000000000".into(),
                notification_channel: channel,
                notification: true,
                ..rule("隔离验收 · 价格穿越")
            };
            rule.mode = alerts::Mode::Once;
            alert_store::save_rule(&core.store, &rule, None)?;
            let observe = |price: &str, offset: u64| {
                (
                    alerts::Observation {
                        key: rule.key.clone(),
                        price: price.into(),
                        source_utc_ms: time + offset,
                        received_mono_ms: offset,
                        generation: 1,
                        ordinal: offset + 1,
                        recovered: offset == 0,
                        valid: true,
                    },
                    alerts::Context {
                        clock: alerts::Clock {
                            utc_ms: time + offset,
                            mono_ms: offset,
                        },
                        generation: 1,
                        source_now_utc_ms: time + offset,
                    },
                )
            };
            let (baseline, context) = observe("8999999999", 0);
            if !simulated
                .process(&core.store, &baseline, context)?
                .is_empty()
            {
                return Err("穿越规则误触发于首笔".into());
            }
            let (current, context) = observe("9000000000", 1);
            simulated
                .process(&core.store, &current, context)?
                .into_iter()
                .find(|event| event.reason == Reason::Crossed)
                .ok_or_else(|| "精确触及警报价未产生穿越事件".into())
        };
    let windows_event = trigger(
        MarketKey::binance("BTCUSDT", PriceKind::Mark),
        NotificationChannel::Windows,
    )?;
    business::deliver_pending(app, Some(time + 1)).await;

    let app_id = HSTRING::from(&app.config().identifier);
    let tag = HSTRING::from(toast_tag(&windows_event.id));
    let group = HSTRING::from(TOAST_GROUP);
    let mut launch = None;
    let toast_ready = until(
        || {
            let notifications = ToastNotificationManager::History()
                .and_then(|history| history.GetHistoryWithId(&app_id))
                .map_err(err)?;
            for index in 0..notifications.Size().map_err(err)? {
                let toast = notifications.GetAt(index).map_err(err)?;
                if toast.Tag().map_err(err)? == tag && toast.Group().map_err(err)? == group {
                    let root = toast
                        .Content()
                        .map_err(err)?
                        .DocumentElement()
                        .map_err(err)?;
                    if root.GetAttribute(h!("activationType")).map_err(err)?
                        != HSTRING::from("protocol")
                    {
                        return Err("Windows 通知没有设置协议激活".into());
                    }
                    launch = Some(root.GetAttribute(h!("launch")).map_err(err)?.to_string());
                    return Ok(true);
                }
            }
            Ok(false)
        },
        6,
    )
    .await;
    ToastNotificationManager::History()
        .and_then(|history| history.RemoveGroupedTagWithId(&tag, &group, &app_id))
        .map_err(err)?;
    toast_ready.map_err(|error| format!("Windows 通知未出现在操作中心：{error}"))?;
    let id = launch
        .as_deref()
        .and_then(activation_event)
        .filter(|id| *id == windows_event.id)
        .ok_or("Windows 通知携带的事件标识无效")?
        .to_owned();
    window(app, move |app| {
        crate::alert_notice::open(app, &id, NotificationChannel::Windows)
    })
    .await?;
    let mark_page = "market-chart:usd_m:BTCUSDT:mark";
    until(|| chart_ready(mark_page), 12).await?;
    check(
        report,
        "market-windows-toast-and-chart",
        true,
        json!({"page":mark_page,"activation":"from-toast-uri"}),
    )?;

    let id = instance.to_owned();
    window(app, move |app| windows::hide_instance(app, &id)).await?;
    let main = window(app, windows::main_window).await?;
    let settings = |command| notification_settings(app.clone(), main.clone(), command);
    let defaults = settings(SettingsCommand::Get).await?;
    check(
        report,
        "island-control-defaults",
        defaults["opacity"] == 100
            && defaults["volume"] == 100
            && defaults["controls"] == json!({"hidden":false,"muted":false})
            && defaults["shortcuts"]["visibility"]["value"] == "Alt+H"
            && defaults["shortcuts"]["mute"]["value"] == "Alt+M",
        defaults["shortcuts"].clone(),
    )?;
    settings(SettingsCommand::Opacity { percent: 65 }).await?;
    settings(SettingsCommand::Toggle {
        control: IslandControl::Visibility,
    })
    .await?;
    let island = trigger(MarketKey::spot("BTCUSDT"), NotificationChannel::Island)?;
    business::deliver_pending(app, Some(time + 1)).await;
    until(
        || {
            Ok(crate::reminder_store::island_history(&core.store)?
                .as_array()
                .is_some_and(|entries| entries.iter().any(|entry| entry["id"] == island.id)))
        },
        8,
    )
    .await?;
    let target = core
        .reminders
        .target(Surface::Notice)
        .ok_or("灵动通知展示目标未建立")?;
    let snapshot = core.reminders.notice_snapshot(&target)?;
    if !snapshot["items"].as_array().is_some_and(|items| {
        items.iter().any(|item| {
            item["notification"]["id"] == island.id
                && item["notification"]["kind"] == "market-alert"
                && item["notification"]["marketAlert"]["direction"] == "up"
                && item["height"] == 48
        })
    }) {
        return Err("灵动通知堆叠中缺少本次警报".into());
    }
    let audio_log = core.store.root.join("logs/current.jsonl");
    until(
        || {
            Ok(std::fs::read_to_string(&audio_log).is_ok_and(|text| {
                text.lines().any(|line| {
                    serde_json::from_str::<Value>(line).is_ok_and(|entry| {
                        entry["category"] == "market-audio" && entry["message"] == island.id
                    })
                })
            }))
        },
        8,
    )
    .await
    .map_err(|error| format!("行情循环铃声未开始：{error}"))?;
    let view = app
        .webview_windows()
        .into_values()
        .find(|window| window.label().starts_with("island-host-"))
        .ok_or("找不到灵动通知窗口")?;
    use tauri_plugin_global_shortcut::GlobalShortcutExt;
    let key = "Ctrl+Alt+Shift+F11";
    settings(SettingsCommand::Shortcut {
        control: IslandControl::Mute,
        value: key.into(),
    })
    .await?;
    let conflict = settings(SettingsCommand::Shortcut {
        control: IslandControl::Visibility,
        value: key.into(),
    })
    .await;
    check(
        report,
        "island-shortcut-rebind-and-conflict",
        conflict.is_err()
            && app.global_shortcut().is_registered(key)
            && settings(SettingsCommand::Get).await?["shortcuts"]["visibility"]["value"] == "Alt+H",
        json!({"customMute":key}),
    )?;
    check(
        report,
        "island-hidden-notice-starts-audio",
        !view.is_visible().map_err(err)?
            && snapshot["hidden"] == true
            && snapshot["muted"] == false
            && snapshot["opacity"] == 65
            && snapshot["audibleMarket"] == island.id,
        json!({"rendererStartedLoopWhileHidden":true,"systemOutputMuted":true}),
    )?;
    IslandControl::Mute.dispatch(app, Some(key.parse().map_err(err)?));
    until(
        || {
            let current = core
                .reminders
                .target(Surface::Notice)
                .ok_or("全局静音后行情卡片消失")?;
            let snapshot = core.reminders.notice_snapshot(&current)?;
            Ok(snapshot["muted"] == true
                && snapshot["hidden"] == true
                && snapshot["audibleMarket"] == island.id)
        },
        3,
    )
    .await?;
    let quiet = settings(SettingsCommand::Volume { percent: 0 }).await?;
    settings(SettingsCommand::Volume { percent: 35 }).await?;
    settings(SettingsCommand::Toggle {
        control: IslandControl::Visibility,
    })
    .await?;
    until(|| view.is_visible().map_err(err), 3).await?;
    let clear = settings(SettingsCommand::Opacity { percent: 0 }).await?;
    until(|| view.is_visible().map(|visible| !visible).map_err(err), 3).await?;
    let active = core
        .reminders
        .target(Surface::Notice)
        .ok_or("完全透明时丢失了通知")?;
    let zero_opacity = core.reminders.notice_snapshot(&active)?;
    settings(SettingsCommand::Opacity { percent: 65 }).await?;
    until(|| view.is_visible().map_err(err), 3).await?;
    let restored = settings(SettingsCommand::Get).await?;
    let unmuted = settings(SettingsCommand::Toggle {
        control: IslandControl::Mute,
    })
    .await?;
    check(
        report,
        "island-visibility-opacity-mute-independent",
        restored["controls"] == json!({"hidden":false,"muted":true})
            && unmuted["controls"] == json!({"hidden":false,"muted":false})
            && clear["opacity"] == 0
            && quiet["volume"] == 0
            && zero_opacity["opacity"] == 0
            && zero_opacity["volume"] == 35
            && zero_opacity["audibleMarket"] == island.id
            && unmuted["opacity"] == 65
            && unmuted["volume"] == 35,
        json!({"sameWindow":view.label(),"zeroOpacityNativeVisible":false,"opacity":65,"volume":35}),
    )?;
    island_surface(
        app.clone(),
        view.clone(),
        IslandCommand::MarketMute {
            id: island.id.clone(),
            muted: true,
        },
    )
    .await?;
    let muted_target = core
        .reminders
        .target(Surface::Notice)
        .ok_or("静音后行情卡片消失")?;
    let muted = core.reminders.notice_snapshot(&muted_target)?;
    check(
        report,
        "market-island-audio-start-and-mute",
        muted["audibleMarket"].is_null()
            && muted["items"].as_array().is_some_and(|items| {
                items.iter().any(|item| {
                    item["notification"]["id"] == island.id && item["notification"]["mute"] == true
                })
            }),
        json!({"rendererStartedLoop":true, "systemOutputMuted":true}),
    )?;
    island_surface(
        app.clone(),
        view,
        IslandCommand::Action {
            id: island.id.clone(),
            action: Action::OpenSource,
        },
    )
    .await?;
    let spot_page = "market-chart:spot:BTCUSDT:last";
    until(|| chart_ready(spot_page), 12).await?;
    check(
        report,
        "market-island-notice-and-chart",
        core.reminders.target(Surface::Notice).is_none(),
        json!({"page":spot_page,"activation":"island-action","dismissedAfterOpening":true}),
    )?;

    let events = alert_store::list_events(&core.store, 0, 20)?;
    let matches_delivery = |id: &str, channel: &str| {
        events.iter().any(|event| {
            event["id"] == id
                && event["reason"] == "crossed"
                && event["notification"] == "sent"
                && event["notificationAttempts"] == 1
                && event["sound"]
                    == if channel == "island" {
                        "island"
                    } else {
                        "suppressed"
                    }
                && event["notificationChannel"].as_str().unwrap_or("windows") == channel
        })
    };
    check(
        report,
        "market-alert-single-event-per-channel",
        events.len() == 2
            && matches_delivery(&windows_event.id, "windows")
            && matches_delivery(&island.id, "island")
            && windows::instance(app, instance)?["visible"] == false,
        json!({"events":events.len(),"normalInstanceShown":false}),
    )?;

    let deletion = trigger(MarketKey::spot("ETHUSDT"), NotificationChannel::Island)?;
    business::deliver_pending(app, Some(time + 1)).await;
    until(
        || {
            Ok(crate::reminder_store::island_history(&core.store)?
                .as_array()
                .is_some_and(|entries| entries.iter().any(|entry| entry["id"] == deletion.id)))
        },
        8,
    )
    .await?;
    let view = app
        .webview_windows()
        .into_values()
        .find(|window| window.label().starts_with("island-host-"))
        .ok_or("找不到待删除警报的通知窗口")?;
    let stale = island_surface(
        app.clone(),
        view.clone(),
        IslandCommand::MarketDeleteRule {
            id: island.id.clone(),
        },
    )
    .await;
    view.eval(r#"document.querySelector('button[aria-label="删除此价格警报规则"]')?.click()"#)
        .map_err(err)?;
    until(
        || {
            let rules = alert_store::list_rules(&core.store)?;
            Ok(!rules.iter().any(|(rule, _)| rule.id == deletion.rule_id)
                && core.reminders.target(Surface::Notice).is_none())
        },
        8,
    )
    .await?;
    let rules = alert_store::list_rules(&core.store)?;
    check(
        report,
        "market-island-delete-rule-button",
        stale.is_err()
            && rules
                .iter()
                .any(|(rule, _)| rule.id == windows_event.rule_id)
            && rules.iter().any(|(rule, _)| rule.id == island.rule_id)
            && alert_store::notification_event(&core.store, &deletion.id).is_ok(),
        json!({"buttonClicked":true,"historyRetained":true,"otherRulesRetained":true}),
    )?;

    // K 线复用时用宿主事件切换页面，窗口 URL 只记录首次打开的页面。
    let id = instance.to_owned();
    window(app, move |app| windows::hide_instance(app, &id)).await?;
    let test = |sample| {
        settings(SettingsCommand::Test {
            channel: crate::reminder_store::Channel::Island,
            sample,
        })
    };
    let snapshot = || {
        let target = core
            .reminders
            .target(Surface::Notice)
            .ok_or("测试通知没有显示目标")?;
        core.reminders.notice_snapshot(&target)
    };
    test(Demo::MarketUp).await?;
    test(Demo::MarketDown).await?;
    let samples = snapshot()?;
    let test_id = |direction: &str| -> AppResult<String> {
        samples["items"]
            .as_array()
            .into_iter()
            .flatten()
            .map(|item| &item["notification"])
            .find(|notice| {
                notice["marketAlert"]["demo"] == true
                    && notice["marketAlert"]["direction"] == direction
            })
            .and_then(|notice| notice["id"].as_str())
            .map(str::to_owned)
            .ok_or_else(|| format!("缺少 {direction} 行情测试卡片"))
    };
    let up = test_id("up")?;
    let down = test_id("down")?;
    until(
        || {
            let history = crate::reminder_store::island_history(&core.store)?;
            Ok(history.as_array().is_some_and(|entries| {
                [&up, &down]
                    .into_iter()
                    .all(|id| entries.iter().any(|entry| entry["id"] == id.as_str()))
            }))
        },
        8,
    )
    .await?;
    island_surface(
        app.clone(),
        view.clone(),
        IslandCommand::MarketMute {
            id: up.clone(),
            muted: true,
        },
    )
    .await?;
    view.eval(r#"document.querySelector(".island.market-alert:has(.market-move.up) button[aria-label='模拟删除警报规则']")?.click()"#).map_err(err)?;
    until(
        || {
            Ok(snapshot()?["items"]
                .as_array()
                .is_some_and(|items| items.len() == 1 && items[0]["notification"]["id"] == down))
        },
        8,
    )
    .await?;
    island_surface(
        app.clone(),
        view.clone(),
        IslandCommand::Action {
            id: down.clone(),
            action: Action::OpenSource,
        },
    )
    .await?;
    until(|| chart_ready("market-chart:usd_m:ETHUSDT:last"), 12)
        .await
        .map_err(|error| format!("下跌测试卡片未打开 ETH 永续 K 线：{error}"))?;
    check(
        report,
        "market-island-test-samples",
        core.reminders.target(Surface::Notice).is_none()
            && alert_store::notification_event(&core.store, &up).is_err()
            && alert_store::notification_event(&core.store, &down).is_err()
            && alert_store::list_rules(&core.store)?.len() == rules.len()
            && alert_store::list_events(&core.store, 0, 20)?.len() == events.len() + 1,
        json!({"upAndDown":true,"simulatedRemoval":true,"chartOpened":true,"realRulesUntouched":true}),
    )?;
    // 验收来电样例的可播放状态时保持物理音频输出静音。
    settings(SettingsCommand::Toggle {
        control: IslandControl::Mute,
    })
    .await?;
    test(Demo::CallSound).await?;
    let call = snapshot()?;
    check(
        report,
        "island-call-sound-test-sample",
        call["items"][0]["notification"]["kind"] == "call"
            && call["items"][0]["notification"]["mute"] == false
            && call["audible"].is_string()
            && call["muted"] == true,
        json!({"playbackSelected":true,"systemOutputMuted":true}),
    )?;
    Ok(())
}

#[cfg(not(windows))]
async fn verify_market_alerts(_: &AppHandle, _: &str, _: &mut Value) -> AppResult<()> {
    Ok(())
}

async fn execute_widgetjs_previews(
    app: &AppHandle,
    c: &Config,
    report: &mut Value,
) -> AppResult<()> {
    let core = app.state::<Core>();
    let entries = presets::catalog()?;
    let ids = entries
        .iter()
        .filter_map(|(item, _)| item["id"].as_str().map(str::to_owned))
        .collect::<Vec<_>>();
    let mut failures = Vec::new();
    if c.mode == "widgetjs" {
        report["selectedPackages"] = json!(ids);
        for (id, (_, path)) in ids.iter().zip(entries.iter()) {
            report["currentPackage"] = json!(id);
            save(c, report)?;
            let result = crate::packages::install(app, path).await;
            let details =
                json!({"package":id,"error":result.as_ref().err(),"syntheticInteraction":false});
            if let Err(error) = check(
                report,
                "external-package-hidden-preview-ready",
                result.is_ok(),
                details,
            ) {
                failures.push(error);
            }
        }
    }
    let snapshot = core.store.snapshot()?;
    let actual = snapshot["packages"]
        .as_array()
        .ok_or("预置登记快照无效")?
        .iter()
        .filter_map(|item| item["id"].as_str())
        .collect::<std::collections::HashSet<_>>();
    check(
        report,
        "all-external-packages-registered-and-retained",
        actual.len() == ids.len() && ids.iter().all(|id| actual.contains(id.as_str())),
        json!({"expected":ids.len(),"actual":actual.len(),"failures":failures}),
    )?;
    check(
        report,
        "preview-only-no-business-instances-or-sessions",
        snapshot["instances"]
            .as_array()
            .is_some_and(|items| items.is_empty())
            && core.sessions.0.lock().map_err(err)?.is_empty()
            && core.trials.lock().map_err(err)?.is_empty(),
        json!({"instances":snapshot["instances"],"normalDatabaseOpened":false}),
    )?;
    if !failures.is_empty() {
        return Err(format!("{}个预置隐藏加载失败，见逐项记录", failures.len()));
    }
    report["currentPackage"] = Value::Null;
    report["status"] = json!(if c.mode == "widgetjs" {
        "restart-ready"
    } else {
        "passed"
    });
    report["scope"] = json!("external-package-hidden-preview-load-and-registry-restart; no-created-business-instances; no-functional-or-visual-acceptance");
    save(c, report)?;
    window(app, windows::quit).await?;
    Ok(())
}

pub fn start(app: &AppHandle) {
    let Some(c) = app.state::<Core>().integration.clone() else {
        return;
    };
    if matches!(
        c.mode.as_str(),
        "manual" | "widgetjs-manual" | "grid-preview" | "trial"
    ) {
        return;
    }
    if c.mode == "market-isolation" {
        crate::market_runtime::start_isolation_check(app, c);
        return;
    }
    let handle = app.clone();
    tauri::async_runtime::spawn(async move {
        let mut report = if c.mode == "resume" || c.mode == "surface" || c.mode == "widgetjs-resume"
        {
            std::fs::read(&c.report)
                .ok()
                .and_then(|b| serde_json::from_slice(&b).ok())
                .unwrap_or(json!({"checks":[]}))
        } else {
            json!({"version":env!("CARGO_PKG_VERSION"),"phase":"normal-application-isolated-integration","checks":[],"normalDatabaseOpened":false,"installationEvidence":false})
        };
        report["reportPath"] = json!(c.report);
        report["status"] = json!("running");
        let _ = save(&c, &report);
        if let Err(e) = execute(&handle, &c, &mut report).await {
            handle.state::<Core>().report(e.clone());
            report["status"] = json!("failed");
            report["error"] = json!(e);
            if c.mode == "official-gallery" {
                if let Ok(views) = handle.state::<Core>().view_reports.lock() {
                    report["trialDiagnostics"] = json!(*views);
                }
            }
            let _ = save(&c, &report);
            if c.standalone_check() {
                handle
                    .state::<Core>()
                    .quitting
                    .store(true, Ordering::Relaxed);
                handle.exit(1);
            }
        }
    });
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn trial_needs_a_marked_root_and_keeps_desktop_shortcuts_free() {
        let root =
            std::env::temp_dir().join(format!("desktop-integration-{}", uuid::Uuid::new_v4()));
        let args = vec![
            "souldesk".into(),
            "--desktop-integration-trial".into(),
            root.to_string_lossy().into_owned(),
        ];
        assert!(parse(&args).is_err());
        std::fs::create_dir(&root).unwrap();
        std::fs::write(root.join("isolated-test-data.marker"), b"trial").unwrap();
        let config = parse(&args).unwrap().unwrap();
        assert_eq!(config.root, root);
        assert!(config.independent_launch());
        assert!(!config.panel_shortcut_enabled());
        assert!(!config.standalone_check());
        assert!(!config.market_check());
        let owner = config.lock_trial().unwrap().unwrap();
        assert_eq!(config.lock_trial().unwrap_err(), "该隔离体验目录已被占用");
        drop(owner);
        assert!(config.lock_trial().unwrap().is_some());
    }

    #[test]
    fn manual_panel_shortcut_is_enabled_without_enabling_automatic_checks() {
        for mode in ["manual", "widgetjs-manual", "first", "resume", "surface"] {
            let config = Config {
                root: PathBuf::new(),
                report: PathBuf::new(),
                mode: mode.into(),
            };
            assert!(config.panel_shortcut_enabled(), "{mode}");
        }
        for mode in [
            "panel",
            "panel-performance",
            "widgetjs",
            "widgetjs-resume",
            "official-gallery",
            "grid-preview",
            "market-isolation",
        ] {
            let config = Config {
                root: PathBuf::new(),
                report: PathBuf::new(),
                mode: mode.into(),
            };
            assert!(!config.panel_shortcut_enabled(), "{mode}");
            assert!(config.standalone_check());
        }
    }

    #[test]
    fn concurrent_exit_events_remain_complete_json_lines() {
        let path =
            std::env::temp_dir().join(format!("souldesk-exit-{}.jsonl", uuid::Uuid::new_v4()));
        let threads = (0..8)
            .map(|worker| {
                let path = path.clone();
                std::thread::spawn(move || {
                    for sequence in 0..40 {
                        append_lifecycle(&path, &json!({"worker":worker,"sequence":sequence}))
                            .unwrap();
                    }
                })
            })
            .collect::<Vec<_>>();
        for thread in threads {
            thread.join().unwrap();
        }
        let text = std::fs::read_to_string(path).unwrap();
        let mut entries = std::collections::HashSet::new();
        for line in text.lines() {
            let value: Value = serde_json::from_str(line).unwrap();
            assert!(entries.insert((
                value["worker"].as_u64().unwrap(),
                value["sequence"].as_u64().unwrap()
            )));
        }
        assert_eq!(entries.len(), 320);
    }
    #[test]
    fn invalid_isolation_never_falls_back_to_normal_data() {
        for args in [
            vec!["app", "--desktop-integration"],
            vec!["app", "--desktop-integration", "relative.json"],
            vec!["app", "--desktop-integration-unknown", "C:/x.json"],
            vec!["app", "--desktop-sandbox", "C:/Users/normal"],
        ] {
            assert!(parse(&args.into_iter().map(String::from).collect::<Vec<_>>()).is_err());
        }
    }
}
