use super::*;

const MINUTE: u64 = 60_000;

pub(super) async fn browser_profile(window: tauri::WebviewWindow) -> AppResult<Value> {
    use ::windows::core::{Interface, PWSTR};
    use webview2_com::{take_pwstr, Microsoft::Web::WebView2::Win32::ICoreWebView2_13};
    let (send, receive) = tokio::sync::oneshot::channel();
    window
        .with_webview(move |platform| {
            let read = || -> ::windows::core::Result<Value> {
                unsafe {
                    let profile = platform
                        .controller()
                        .CoreWebView2()?
                        .cast::<ICoreWebView2_13>()?
                        .Profile()?;
                    let mut value = PWSTR::null();
                    profile.ProfileName(&mut value)?;
                    let name = take_pwstr(value);
                    let mut value = PWSTR::null();
                    profile.ProfilePath(&mut value)?;
                    Ok(json!({"name":name,"path":take_pwstr(value)}))
                }
            };
            let _ = send.send(read().map_err(err));
        })
        .map_err(err)?;
    tokio::time::timeout(Duration::from_secs(3), receive)
        .await
        .map_err(err)?
        .map_err(err)?
}

pub(super) async fn check_browser_storage(
    app: &AppHandle,
    label: &str,
    script: &str,
) -> AppResult<()> {
    let (send, mut receive) = tokio::sync::mpsc::channel(1);
    app.get_webview_window(label)
        .ok_or("找不到存储验证窗口")?
        .eval_with_callback(script, move |value| {
            let _ = send.try_send(value);
        })
        .map_err(err)?;
    let value = tokio::time::timeout(Duration::from_secs(3), receive.recv())
        .await
        .map_err(err)?
        .ok_or("未收到浏览器存储测试结果")?;
    if value != "true" {
        return Err(format!("WebView2 浏览器存储隔离检查失败：{label}"));
    }
    Ok(())
}

pub(crate) async fn execute(
    app: &AppHandle,
    c: &Config,
    report: &mut Value,
    port: u16,
) -> AppResult<()> {
    let core = app.state::<Core>();
    core.business.charts.enable_isolated_recovery_trace();
    let seed: Value =
        serde_json::from_slice(&std::fs::read(c.root.join("seed.json")).map_err(err)?)
            .map_err(err)?;
    let instance = seed["instance"].as_str().ok_or("缺少面板实例")?;
    let desktop = format!("float-{}", seed["desktop"].as_str().ok_or("缺少桌面实例")?);
    let detail = format!("detail-{instance}");
    let surfaces = [("panel", 4), (desktop.as_str(), 4), (detail.as_str(), 1)];
    report["source"] =
        json!("真实币安 USDⓈ-M WebSocket 和 REST，通过仅供本次测试的回环代理中断连接");

    let startup = Instant::now();
    window(app, |app| {
        windows::restore(app)?;
        windows::set_panel_locked(app, true)
    })
    .await?;
    report["coldPanel"] = live_panel(app, instance).await?;
    if std::env::args().any(|arg| arg == "--market-startup-price-check") {
        until(
            || {
                let health = core.business.feed.health()?;
                Ok(health["status"] == "connected"
                    && health["received"].as_u64().is_some_and(|count| count > 4)
                    && !phase("panel", startup, 4, None)["allFreshQuotesMs"].is_null())
            },
            20,
        )
        .await?;
        report["coldStreamHandoff"] = phase("panel", startup, 4, None);
        report["status"] = json!("passed");
        super::super::save(c, report)?;
        return window(app, windows::quit).await;
    }
    let detail_started = Instant::now();
    let id = instance.to_owned();
    window(app, move |app| {
        windows::detail_at(app, &id, "market-chart:usd_m:BTCUSDT:last")
    })
    .await?;
    until(
        || {
            Ok(surfaces.iter().all(|(label, count)| {
                let sample = phase(label, startup, *count, None);
                !sample["allFreshQuotesMs"].is_null() && !sample["allCandlesMs"].is_null()
            }))
        },
        25,
    )
    .await
    .map_err(|error| format!("断线前行情未就绪：{error}"))?;

    if std::env::args().any(|arg| arg == "--market-chart-priority-check") {
        report["source"] = json!("通过同一隔离回环转发接收币安真实报价与 K 线");
        let label = detail.clone();
        window(app, move |app| {
            windows::release(app, &label)?;
            windows::destroy_window(app, &label)?;
            windows::set_panel_locked(app, false)
        })
        .await?;
        report["chartPriority"] = compare_chart_priority(app, instance).await?;
        report["status"] = json!("passed");
        super::super::save(c, report)?;
        return window(app, windows::quit).await;
    }

    let pid = async |label: &str| {
        super::super::panel_browser_process_id(app.get_webview_window(label).ok_or("缺少行情窗口")?)
            .await
    };
    let (panel_pid, desktop_pid, detail_pid) =
        tokio::try_join!(pid("panel"), pid(&desktop), pid(&detail))?;
    let isolated = c.isolated_market_display_profile();
    let shared_panel = !isolated && !c.separate_market_panel_browser();
    if (desktop_pid != detail_pid) != isolated
        || (panel_pid == desktop_pid) != shared_panel
        || (panel_pid == detail_pid) != shared_panel
    {
        return Err("行情桌面、详情与侧栏的浏览器进程归属不符合对照条件".into());
    }
    let profile = |label: &str| app.get_webview_window(label).ok_or("缺少行情窗口");
    let (panel_profile, desktop_profile, detail_profile) = tokio::try_join!(
        browser_profile(profile("panel")?),
        browser_profile(profile(&desktop)?),
        browser_profile(profile(&detail)?)
    )?;
    if panel_profile["path"] == desktop_profile["path"]
        || panel_profile["path"] == detail_profile["path"]
        || (desktop_profile["path"] != detail_profile["path"]) != isolated
        || (shared_panel && desktop_profile["name"] != "SoulDeskMarket")
    {
        return Err("侧栏与桌面行情的浏览器配置文件隔离不符合预期".into());
    }
    check_browser_storage(
        app,
        "panel",
        "(()=>{localStorage.setItem('souldesk-isolated-profile-probe','panel');return true;})()",
    )
    .await?;
    check_browser_storage(app, &desktop, "(()=>{if(localStorage.getItem('souldesk-isolated-profile-probe')!==null)return false;localStorage.setItem('souldesk-isolated-profile-probe','market');return true;})()").await?;
    let detail_check = if isolated {
        "localStorage.getItem('souldesk-isolated-profile-probe')===null"
    } else {
        "localStorage.getItem('souldesk-isolated-profile-probe')==='market'"
    };
    check_browser_storage(app, &detail, detail_check).await?;
    let browser_bytes = windows::market_browser_usage(&core.store.root)
        .await
        .filter(|bytes| isolated || *bytes > 0)
        .ok_or("行情浏览器用量未包含已创建的配置文件")?;
    let mut observed_processes = std::collections::BTreeMap::new();
    let mut memory = || -> AppResult<u64> {
        Ok(crate::view_probe::processes(&mut observed_processes)?
            .iter()
            .filter_map(|process| process["privateBytes"].as_u64())
            .sum())
    };
    report["displayBrowsers"] = json!({"panelPid":panel_pid,"desktopPid":desktop_pid,"detailPid":detail_pid,
        "privateBytes":memory()?, "profileBytes":browser_bytes, "sharedPanel":shared_panel, "storageIsolated":true,
        "profiles":{"panel":panel_profile,"desktop":desktop_profile,"detail":detail_profile},
        "detail":phase(&detail,detail_started,1,None)});

    if !isolated {
        let mut reopens = Vec::new();
        for _ in 0..3 {
            window(app, close_panel_for_reopen).await?;
            if app.get_webview_window("panel").is_some()
                || core
                    .sessions
                    .0
                    .lock()
                    .map_err(err)?
                    .values()
                    .any(|session| session.window == "panel")
            {
                return Err("收起后面板窗口或组件会话仍在运行".into());
            }
            tokio::time::sleep(Duration::from_millis(800)).await;
            let closed_memory = memory()?;
            let mut sample = live_panel(app, instance).await?;
            if (sample["browserProcessId"] == desktop_pid) != shared_panel
                || sample["openPhases"]["createdWebView"] != true
            {
                return Err("面板重开未按预期复用浏览器进程并创建新的视图".into());
            }
            check_browser_storage(
                app,
                "panel",
                "localStorage.getItem('souldesk-isolated-profile-probe')==='panel'",
            )
            .await?;
            sample["closedPrivateBytes"] = json!(closed_memory);
            sample["openPrivateBytes"] = json!(memory()?);
            reopens.push(sample);
        }
        report["sharedBrowserReopens"] = json!(reopens);
        super::super::save(c, report)?;
    }

    let feed = &core.business.feed;
    // 在收盘至少还有 15 秒时切断流，目标分钟在断线中确定收盘。
    until(
        || Ok(feed.source_now().is_some_and(|utc| utc % MINUTE <= 45_000)),
        20,
    )
    .await?;
    let target = feed.source_now().ok_or("交易所时钟未就绪")? / MINUTE * MINUTE;
    let before = feed.health()?["generation"]
        .as_u64()
        .ok_or("缺少连接代次")?;
    let disconnected = Instant::now();
    let cut = control(port, "down").await?;
    report["interruption"] = json!({"cut":cut,"missingOpenTime":target,"generationBefore":before});
    if cut["closedStreamingTunnels"].as_u64().unwrap_or(0) == 0 {
        return Err("代理没有断开真实币安行情 WebSocket".into());
    }
    until(
        || {
            Ok(feed.health()?["generation"]
                .as_u64()
                .is_some_and(|value| value > before))
        },
        5,
    )
    .await?;
    tokio::time::sleep(Duration::from_millis(400)).await;
    let offline = Instant::now();
    let alert = super::super::rule("真实币安恢复后到价");
    alert_store::save_rule(&core.store, &alert, None)?;

    // 断线时销毁并重开面板，桌面卡片和详情会话持续显示。
    window(app, |app| {
        close_panel_for_reopen(app)?;
        windows::show_panel(app, false)
    })
    .await?;
    until(
        || {
            Ok(surfaces.iter().all(|(label, count)| {
                phase(label, offline, *count, None)["offlineQuotes"]
                    .as_u64()
                    .unwrap_or(0)
                    >= *count as u64
            }))
        },
        8,
    )
    .await
    .map_err(|error| format!("断线后旧报价未标为不可用：{error}"))?;
    until(
        || {
            Ok(feed
                .source_now()
                .is_some_and(|utc| utc >= target + MINUTE + 1_500))
        },
        64,
    )
    .await?;
    let offline_panel = phase("panel", offline, 4, Some(target));
    let offline_detail = phase(&detail, offline, 1, Some(target));
    let offline_desktop = phase(&desktop, offline, 4, Some(target));
    report["offline"] =
        json!({"panel":offline_panel,"desktop":offline_desktop,"detail":offline_detail});
    report["offlineObservedMs"] = json!(offline.elapsed().as_millis());
    report["quoteTransport"] = json!(if c.market_poll_quotes() {
        "poll"
    } else {
        "changed"
    });
    super::super::save(c, report)?;
    if offline_panel["nativeFrame"]["charts"] != 4
        || offline_panel["nativeFrame"]["quotes"] != 0
        || offline_panel["componentPaintedMs"].is_null()
        || [&offline_panel, &offline_desktop, &offline_detail]
            .iter()
            .any(|sample| !sample["firstFreshQuoteMs"].is_null() || !sample["repairedMs"].is_null())
        || events(app, &alert.id)? != 0
    {
        return Err("断线期间图表未保留、旧报价被当成实时数据或规则提前触发".into());
    }

    if std::env::args().any(|arg| arg == "--market-recovery-long-backoff") {
        // 等目标分钟收盘后，再在长退避刚开始时恢复真实转发。
        let deadline = Instant::now() + Duration::from_secs(34);
        loop {
            let state = control(port, "state").await?;
            if disconnected.elapsed() >= Duration::from_secs(30)
                && state["rejectedFuturesStreams"]
                    .as_u64()
                    .is_some_and(|count| count >= 5)
                && state["lastRejectedFuturesStreamAgeMs"]
                    .as_u64()
                    .is_some_and(|age| age < 450)
            {
                report["backoffRestoreGate"] = state;
                break;
            }
            if Instant::now() >= deadline {
                return Err("未捕捉到长退避开始时的币安重连".into());
            }
            tokio::time::sleep(Duration::from_millis(110)).await;
        }
    }
    let restored = Instant::now();
    report["restoredAtMs"] = json!(now_ms());
    report["relayAfterOutage"] = control(port, "up").await?;
    report["outageMs"] = json!(restored.duration_since(disconnected).as_millis());
    let recovered = |label, count| phase(label, restored, count, Some(target));
    let outcome = until(
        || {
            Ok(surfaces.iter().all(|(label, count)| {
                let sample = recovered(label, *count);
                !sample["allFreshQuotesMs"].is_null() && !sample["repairedMs"].is_null()
            }) && events(app, &alert.id)? == 1)
        },
        48,
    )
    .await;
    report["recovery"] = json!({
        "panel":recovered("panel",4),"desktop":recovered(&desktop,4),"detail":recovered(&detail,1),
        "alertEventCount":events(app,&alert.id)?,"generationAfter":feed.health()?["generation"],
    });
    super::super::save(c, report)?;
    outcome.map_err(|error| format!("真实币安恢复时有视图未收到新报价或补齐的 K 线：{error}"))?;
    let sampling = Instant::now();
    tokio::time::sleep(Duration::from_secs(12)).await;
    let payload = |label| -> AppResult<Value> {
        let samples = OBSERVED.lock().map_err(err)?;
        let (responses, rows, bytes) = samples
            .iter()
            .filter(|sample| sample.at >= sampling && sample.label == label)
            .filter_map(|sample| sample.candle_payload)
            .fold((0, 0, 0), |(responses, rows, bytes), (r, b)| {
                (responses + 1, rows + r, bytes + b)
            });
        if responses < 8 || rows == 0 {
            return Err(format!("持续行情缺少 K 线传输样本：{label}"));
        }
        Ok(json!({"responses":responses,"rows":rows,"jsonBytes":bytes}))
    };
    report["steadyCandlePayload"] = json!({"durationMs":sampling.elapsed().as_millis(),
        "mode":if c.market_full_view_rows() {"full"} else {"tail"},
        "panel":payload("panel")?,"desktop":payload(desktop.as_str())?,"detail":payload(detail.as_str())?});
    report["steadyQuoteDelivery"] = json!({"durationMs":sampling.elapsed().as_millis(),
        "panel":phase("panel", sampling, 4, None)["quoteDelivery"],
        "desktop":phase(&desktop, sampling, 4, None)["quoteDelivery"],
        "detail":phase(&detail, sampling, 1, None)["quoteDelivery"]});
    let label = detail.clone();
    window(app, move |app| {
        windows::release(app, &label)?;
        windows::destroy_window(app, &label)
    })
    .await?;
    let detail_closed = Instant::now();
    until(
        || Ok(!phase(&desktop, detail_closed, 4, None)["allFreshQuotesMs"].is_null()),
        8,
    )
    .await?;
    if pid(&desktop).await? != desktop_pid || app.get_webview_window(&detail).is_some() {
        return Err("关闭详情影响了桌面行情浏览器进程".into());
    }
    report["desktopAfterDetailClosed"] = json!(true);
    if std::env::args().any(|arg| arg == "--market-detail-cache-expiry") {
        report["detailCacheExpiry"] = detail_cache_expiry(app, instance, &detail).await?;
        super::super::save(c, report)?;
    }
    if !isolated {
        let before = core
            .business
            .charts
            .cache_usage(&core.store.root, false)
            .await?;
        if before.candles == 0 || before.journal_bytes == 0 {
            return Err("行情缓存回收检查缺少已写入的 K 线或日志".into());
        }
        window(app, |app| windows::show_settings_tab(app, "data")).await?;
        super::super::panel_ui_event(app, "main", "#market-cache",
            "const button=Array.from(node.querySelectorAll('button')).find(item=>item.textContent==='回收写入日志'); if(!button||button.disabled)return false; button.click()").await?;
        super::super::panel_ui_event(app, "main", "#market-cache",
            "if(!node.querySelector('[role=status]')?.textContent.includes('已回收可截断的写入日志'))return false").await?;
        let after = core
            .business
            .charts
            .cache_usage(&core.store.root, false)
            .await?;
        if after.candles < before.candles || after.journal_bytes >= before.journal_bytes {
            return Err("回收日志后 K 线减少或日志未缩小".into());
        }
        report["cacheMaintenance"] = json!({"before":before,"after":after});
    }
    report["status"] = json!("passed");
    super::super::save(c, report)?;
    window(app, windows::quit).await
}

async fn detail_cache_expiry(app: &AppHandle, instance: &str, detail: &str) -> AppResult<Value> {
    let core = app.state::<Core>();
    // 另选详情独用的小时线，原先的分钟线仍用于已完成的实盘补齐检查。
    core.store.db.lock().map_err(err)?.execute(
        "UPDATE widget_instances SET storage=json_set(storage,'$.chartPeriod','1h') WHERE id=?1",
        [instance],
    ).map_err(err)?;
    let key = MarketKey::binance("BTCUSDT", PriceKind::Last);
    let rows = || core.business.charts.isolated_view_rows(&key, "1h");
    let open = || {
        let instance = instance.to_owned();
        window(app, move |app| {
            windows::detail_at(app, &instance, "market-chart:usd_m:BTCUSDT:last")
        })
    };
    let close = || {
        let label = detail.to_owned();
        window(app, move |app| {
            windows::release(app, &label)?;
            windows::destroy_window(app, &label)
        })
    };

    let started = Instant::now();
    open().await?;
    until(
        || Ok(rows()? > 64 && !phase(detail, started, 1, None)["allCandlesMs"].is_null()),
        16,
    )
    .await?;
    let open_rows = rows()?;
    close().await?;
    let closed = Instant::now();
    until(|| Ok(rows()? == 64), 21)
        .await
        .map_err(|error| format!("详情关闭后未释放超出原生预览的 K 线：{error}"))?;
    let idle_ms = closed.elapsed().as_millis();
    let idle_rows = rows()?;
    let reopened = Instant::now();
    open().await?;
    let received_rows = || -> AppResult<usize> {
        let samples = OBSERVED.lock().map_err(err)?;
        Ok(samples
            .iter()
            .filter(|sample| sample.label == detail && sample.at >= reopened)
            .flat_map(|sample| &sample.rows)
            .filter(|(symbol, _)| *symbol == key.symbol)
            .flat_map(|(_, times)| times.iter().copied())
            .collect::<HashSet<_>>()
            .len())
    };
    until(
        || Ok(rows()? >= open_rows && received_rows()? >= open_rows - 1),
        16,
    )
    .await
    .map_err(|error| format!("重开后未恢复完整详情 K 线：{error}"))?;
    let result = json!({
        "openRows":open_rows, "idleRows":idle_rows, "idleMs":idle_ms,
        "reopenedRows":rows()?, "reopenedMs":reopened.elapsed().as_millis(),
        "reopenedClosedRowsDelivered":received_rows()?,
        "reopenedView":phase(detail, reopened, 1, None)
    });
    close().await?;
    Ok(result)
}

fn close_panel_for_reopen(app: &AppHandle) -> AppResult<()> {
    windows::set_panel_locked(app, false)?;
    windows::collapse(app)?;
    windows::set_panel_locked(app, true)
}
