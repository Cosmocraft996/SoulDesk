//! 独立警报进程的订阅、任务监督和状态采集。通知递送不在这里执行。
use super::{
    evidence, inject_restart_fixture, maintain_child, publish_clock, publish_worker_health,
    runtime_dir, session_uptime_ms, SourceClock, RECONNECT, RUN_STATE,
};
use crate::{
    alert_store,
    alerts::MarketKey,
    business, market,
    network::NetworkConfig,
    store::{err, now_ms, AppResult, Store},
};
use serde_json::{json, Value};
use std::{
    sync::{Arc, TryLockError},
    time::{Duration, Instant},
};
use tokio::{
    sync::{mpsc, watch},
    task::JoinSet,
};

pub(super) fn run(store: Store, check: bool) -> AppResult<()> {
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
        .map_err(err)?;
    let result = runtime.block_on(run_core(Arc::new(store), check));
    if result.is_err() {
        // 仅限独立核心进程。异常任务卡在同步调用中时，不能无限等待线程退出。
        runtime.shutdown_timeout(Duration::from_secs(2));
    }
    result
}

#[derive(PartialEq)]
struct Control {
    revision: u64,
    network: Option<String>,
    reconnect: Option<String>,
    stopped: bool,
}

impl Control {
    fn changes(
        store: &Store,
        previous: Option<&Self>,
    ) -> AppResult<Option<(Self, Vec<MarketKey>)>> {
        // 规则事务可能持有同一把锁。跳过本轮配置读取，让监督逻辑继续观察消费进度。
        let db = match store.db.try_lock() {
            Ok(db) => db,
            Err(TryLockError::WouldBlock) => return Ok(None),
            Err(error) => return Err(err(error)),
        };
        let mut query = db
            .prepare_cached(
                "SELECT revision, (SELECT value FROM app_settings WHERE key='network'),
             (SELECT value FROM app_settings WHERE key=?1),
             EXISTS(SELECT 1 FROM app_settings WHERE key=?2 AND value='stopped')
             FROM market_rule_revision WHERE id=1",
            )
            .map_err(err)?;
        let next = query
            .query_row([RECONNECT, RUN_STATE], |row| {
                Ok(Self {
                    revision: row.get(0)?,
                    network: row.get(1)?,
                    reconnect: row.get(2)?,
                    stopped: row.get(3)?,
                })
            })
            .map_err(err)?;
        if next.stopped {
            return Ok(Some((next, Vec::new())));
        }
        if previous == Some(&next) {
            return Ok(None);
        }
        // 复用同一次非阻塞加锁。另一连接若在版本读取后提交，下轮仍会发现新版本。
        let keys = alert_store::active_rule_keys(&db)?.collect();
        Ok(Some((next, keys)))
    }

    fn resolve(&self) -> AppResult<NetworkConfig> {
        self.network
            .as_ref()
            .and_then(|value| serde_json::from_str::<Value>(value).ok())
            .map_or_else(
                || business::resolve_network(&json!({"mode":"system"})),
                |value| business::resolve_network(&value),
            )
    }
}

struct AlertFeed {
    feed: Arc<market::Feed>,
    channels: Option<(
        watch::Receiver<market::Desired>,
        mpsc::Sender<market::Input>,
    )>,
    watch: ConsumptionWatch,
    previous_status: String,
    active_rules: usize,
}

impl AlertFeed {
    fn apply(
        &mut self,
        store: &Arc<Store>,
        tasks: &mut JoinSet<()>,
        keys: &[MarketKey],
        network: Option<&NetworkConfig>,
        reconnect: bool,
    ) {
        let matching = keys.iter().filter(|key| key.market == self.feed.market);
        // 同一合约可有多条规则，订阅才按行情身份去重。
        self.active_rules = matching.clone().count();
        self.feed.desired.send_if_modified(|desired| {
            let wanted = if network.is_some() {
                matching.cloned().collect()
            } else {
                Default::default()
            };
            let changed =
                desired.keys != wanted || network.is_some_and(|value| value != &desired.network);
            if reconnect {
                desired.reconnect += 1;
            }
            desired.keys = wanted;
            if let Some(value) = network {
                desired.network = value.clone();
            }
            changed || reconnect
        });
        if network.is_some() {
            if let Some((desired, tx)) = self.channels.take() {
                tasks.spawn(market::run_shared(
                    self.feed.clone(),
                    desired,
                    Some(tx),
                    Some(store.clone()),
                ));
            }
        }
    }

    fn log_changes(&mut self, store: &Store) -> AppResult<()> {
        let status = business::market_log_status(&self.feed, "alerts")?;
        if status != self.previous_status {
            // 日志目录不可写时仍要继续接收行情，不能让守护进程反复重启核心。
            if let Err(error) = store.log("market", &status) {
                eprintln!("行情状态日志写入失败：{error}");
            }
            self.previous_status = status;
        }
        Ok(())
    }
}

// 行情读取和规则消费都应贯穿核心的整个生命周期。异常退出时不写正常停止标记，
// 由桌面的既有进程守护重新启动，通过检查点恢复，避免核心仍在发布失真的健康状态。
fn check_feed_tasks(tasks: &mut JoinSet<()>) -> AppResult<()> {
    match tasks.try_join_next() {
        None => Ok(()),
        Some(Ok(())) => Err("常驻行情任务意外结束".into()),
        Some(Err(error)) => Err(format!("常驻行情任务异常：{error}")),
    }
}

// 无成交、断网和无订阅都允许无限期空闲。连续观察到同一笔工作停滞才重启核心。
#[derive(Default)]
struct ConsumptionWatch {
    pending: Option<(u64, Instant)>,
}

impl ConsumptionWatch {
    fn stalled(&mut self, step: Option<u64>, now: Instant) -> bool {
        match (self.pending, step) {
            (Some((previous, since)), Some(current)) if previous == current => {
                now.saturating_duration_since(since) >= Duration::from_secs(30)
            }
            _ => {
                self.pending = step.map(|step| (step, now));
                false
            }
        }
    }
}

async fn run_core(store: Arc<Store>, check: bool) -> AppResult<()> {
    let recovery = Arc::new(crate::market_replay::Session::begin(&store, check)?);
    let mut tasks = JoinSet::new();
    let mut feeds = Vec::new();
    let mut fixture = None;
    let mut recovery_fixture_sent = false;
    for name in ["usd_m", "spot"] {
        let (feed, desired, tx, input) = market::Feed::for_alerts(NetworkConfig::Direct, name);
        tasks.spawn(business::consume_feed(
            store.clone(),
            feed.clone(),
            input,
            Some(recovery.clone()),
        ));
        if check && name == "usd_m" && !runtime_dir(&store.root).join("quote.json").is_file() {
            fixture = Some(tx.clone());
        }
        feeds.push(AlertFeed {
            feed,
            channels: Some((desired, tx)),
            watch: ConsumptionWatch::default(),
            previous_status: String::new(),
            active_rules: 0,
        });
    }
    let mut applied: Option<Control> = None;
    let mut invalid_network = false;
    let mut child = None;
    let mut child_check = None;
    let mut last_health: Option<Instant> = None;
    let mut last_clock: Option<Instant> = None;
    let mut timer = tokio::time::interval(Duration::from_millis(300));
    timer.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    if check {
        evidence(&store.root, "core", json!({"pid":std::process::id()}))?;
    }
    loop {
        timer.tick().await;
        let control = Control::changes(&store, applied.as_ref())?;
        if control.as_ref().is_some_and(|(c, _)| c.stopped)
            || (check && store.root.join("stop-isolation.marker").is_file())
        {
            break;
        }
        if let Err(error) = check_feed_tasks(&mut tasks) {
            let _ = store.log("error", &error);
            return Err(error);
        }
        if child_check.is_none_or(|at: Instant| at.elapsed() >= Duration::from_secs(2)) {
            child_check = Some(Instant::now());
            if let Err(error) = maintain_child(&store, &mut child, "notice", check) {
                let _ = store.log("error", &format!("灵动通知进程启动失败：{error}"));
            }
        }
        if check {
            if let Some((next, _)) = control {
                applied = Some(next);
            }
            if runtime_dir(&store.root).join("ui-frozen.json").is_file() {
                if let Some(tx) = fixture.take() {
                    let beginning = now_ms();
                    market::isolation_fixture(&feeds[0].feed, tx, beginning).await?;
                    evidence(
                        &store.root,
                        "quote",
                        json!({"base":beginning,"spike":beginning + 80,"returned":beginning + 160}),
                    )?;
                }
            }
            if !recovery_fixture_sent
                && runtime_dir(&store.root)
                    .join("restart-request.json")
                    .is_file()
            {
                if let Some((_, tx)) = &feeds[0].channels {
                    inject_restart_fixture(&store, &feeds[0].feed, tx).await?;
                    recovery_fixture_sent = true;
                }
            }
        } else if let Some((next, keys)) = control {
            let reconnect =
                applied.as_ref().and_then(|p| p.reconnect.as_ref()) != next.reconnect.as_ref();
            let network = next.resolve();
            invalid_network = network.is_err();
            if let Err(error) = &network {
                let _ = store.log("error", error);
            }
            for feed in &mut feeds {
                feed.apply(&store, &mut tasks, &keys, network.as_ref().ok(), reconnect);
            }
            applied = Some(next);
        }
        for feed in &mut feeds {
            feed.log_changes(&store)?;
        }
        if last_health.is_none_or(|at| at.elapsed() >= Duration::from_secs(1)) {
            let now = Instant::now();
            let interrupted = last_health
                .replace(now)
                .is_some_and(|last| now.saturating_duration_since(last) >= Duration::from_secs(3));
            let mut markets = json!({});
            for stream in &mut feeds {
                let feed = &stream.feed;
                if interrupted {
                    // 休眠或调度中断后重新观察，不把未采样的时长计入停滞。
                    stream.watch.pending = None;
                }
                if stream.watch.stalled(feed.pending_step(), now) {
                    let error = format!("{} 警报队列连续 30 秒未推进", feed.market);
                    let _ = store.log("error", &error);
                    return Err(error);
                }
                let mut health = feed.health()?;
                health["activeRules"] = json!(stream.active_rules);
                if invalid_network && stream.active_rules != 0 {
                    health["status"] = json!("configuration_error");
                    health["error"] = json!("网络设置无法使用，请检查连接设置后重连。");
                }
                markets[feed.market] = health;
            }
            if let Err(error) = publish_worker_health(&store.root, markets, session_uptime_ms()) {
                let _ = store.log("error", &format!("警报后台状态同步失败：{error}"));
            }
        }
        // 首次校时立即发布，随后由通知进程用单调时钟推算，不必每轮替换文件。
        if last_clock.is_none_or(|at| at.elapsed() >= Duration::from_millis(900)) {
            if let Some(now) = feeds.iter().find_map(|stream| stream.feed.source_now()) {
                if let Err(error) = publish_clock(
                    &store.root,
                    SourceClock {
                        sampled_at: session_uptime_ms(),
                        source_now: now,
                    },
                ) {
                    let _ = store.log("error", &format!("行情源时钟同步失败：{error}"));
                } else {
                    last_clock = Some(Instant::now());
                }
            }
        }
    }
    for stream in &feeds {
        let feed = &stream.feed;
        feed.cancel.cancel();
        drop(
            feed.processing
                .lock()
                .unwrap_or_else(|error| error.into_inner()),
        );
    }
    recovery.finish(&store)
}

#[cfg(test)]
mod tests {
    use super::super::{notifier_running, owner, request_reconnect, stop, wait_evidence};
    use super::*;
    use std::{fs, sync::atomic::Ordering};

    #[test]
    fn control_reads_do_not_block_supervision_and_detect_network_or_stop_changes() {
        let root =
            std::env::temp_dir().join(format!("souldesk-core-control-{}", uuid::Uuid::new_v4()));
        let store = Store::open(root).unwrap();
        let read = || Control::changes(&store, None).unwrap().unwrap().0;
        let first = read();
        assert!(!first.stopped);
        {
            let _transaction = store.db.lock().unwrap();
            assert!(Control::changes(&store, None).unwrap().is_none());
        }
        assert!(Control::changes(&store, Some(&first)).unwrap().is_none());
        store
            .save_preference("network", r#"{"mode":"direct"}"#)
            .unwrap();
        assert!(Control::changes(&store, Some(&first)).unwrap().is_some());
        assert_eq!(read().resolve().unwrap(), NetworkConfig::Direct);
        request_reconnect(&store).unwrap();
        assert!(read().reconnect.is_some());
        stop(&store).unwrap();
        assert!(read().stopped);
    }

    #[test]
    fn stalled_consumer_needs_the_same_pending_work_for_thirty_seconds() {
        let (feed, _, tx, _input) = market::Feed::for_alerts(NetworkConfig::Direct, "spot");
        let at = Instant::now();
        let mut watch = ConsumptionWatch::default();
        assert!(!watch.stalled(feed.pending_step(), at));
        assert!(!watch.stalled(feed.pending_step(), at + Duration::from_secs(3600)));
        let start = at + Duration::from_secs(3601);
        let reservation = tx.try_reserve().unwrap();
        assert_eq!(feed.pending_step(), Some(0));
        assert!(!watch.stalled(feed.pending_step(), start));
        assert!(!watch.stalled(feed.pending_step(), start + Duration::from_secs(29)));
        feed.consumer_step.store(1, Ordering::Relaxed);
        drop(reservation);
        assert!(!watch.stalled(feed.pending_step(), start + Duration::from_secs(30)));
        assert!(!watch.stalled(feed.pending_step(), start + Duration::from_secs(59)));
        assert!(watch.stalled(feed.pending_step(), start + Duration::from_secs(60)));
        feed.consumer_step.store(2, Ordering::Relaxed);
        assert!(!watch.stalled(feed.pending_step(), start + Duration::from_secs(61)));
        assert!(watch.pending.is_none());
    }

    #[tokio::test]
    async fn core_counts_rules_per_market_and_reloads_changes_from_the_desktop() {
        use crate::alerts::{Direction, Mode, Rule};
        let root =
            std::env::temp_dir().join(format!("souldesk-core-changes-{}", uuid::Uuid::new_v4()));
        let desktop = Store::open_desktop(root.clone(), true).unwrap();
        fs::create_dir_all(runtime_dir(&root)).unwrap();
        // 使用正常核心循环，但无效的网络选项不允许建立连接，也不启动通知窗口。
        let _notice = owner(&root, "notice").unwrap().unwrap();
        desktop
            .save_preference("network", r#"{"mode":"invalid"}"#)
            .unwrap();
        let mut rule = Rule {
            id: uuid::Uuid::new_v4().to_string(),
            revision: 1,
            name: "同一标的".into(),
            key: MarketKey::spot("ETHUSDT"),
            direction: Direction::Up,
            condition: Default::default(),
            threshold: "100".into(),
            mode: Mode::Once,
            cooldown_ms: 10_000,
            enabled: true,
            notification: true,
            notification_channel: Default::default(),
            sound: false,
        };
        alert_store::save_rule(&desktop, &rule, None).unwrap();
        rule.id = uuid::Uuid::new_v4().to_string();
        alert_store::save_rule(&desktop, &rule, None).unwrap();
        let worker = Store::open_market_worker(root.clone(), "market-core").unwrap();
        let observe = async {
            let first = wait_evidence(&root, "core-health").await.unwrap();
            assert_eq!(first["markets"]["spot"]["activeRules"], 2);
            assert_eq!(first["markets"]["spot"]["status"], "configuration_error");
            assert_eq!(first["markets"]["usd_m"]["activeRules"], 0);
            alert_store::remove_rule(&desktop, &rule.id, 1).unwrap();
            loop {
                let health = wait_evidence(&root, "core-health").await.unwrap();
                if health["markets"]["spot"]["activeRules"] == 1 {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(40)).await;
            }
            stop(&desktop).unwrap();
        };
        tokio::time::timeout(Duration::from_secs(8), async {
            let (result, ()) = tokio::join!(run_core(Arc::new(worker), false), observe);
            result.unwrap();
        })
        .await
        .unwrap();
    }

    #[tokio::test]
    async fn core_publishes_health_despite_unwritable_status_log() {
        let root = std::env::temp_dir().join(format!("souldesk-core-log-{}", uuid::Uuid::new_v4()));
        let store = Arc::new(Store::open(root.clone()).unwrap());
        fs::create_dir_all(runtime_dir(&root)).unwrap();
        fs::create_dir_all(root.join("logs/current.jsonl")).unwrap();
        assert!(store.log("market", "受控日志故障").is_err());
        // 持有通知身份，避免测试启动桌面进程。
        let _notice = owner(&root, "notice").unwrap().unwrap();
        assert_eq!(notifier_running(&root), Some(true));
        let running = run_core(store.clone(), true);
        tokio::pin!(running);
        tokio::select! {
            result = &mut running => panic!("核心提前退出：{result:?}"),
            result = wait_evidence(&root, "core-health") => {
                assert_eq!(result.unwrap()["markets"]["spot"]["activeRules"], 0);
            }
        }
        stop(&store).unwrap();
        tokio::time::timeout(Duration::from_secs(3), running)
            .await
            .unwrap()
            .unwrap();
        drop(_notice);
        assert_eq!(notifier_running(&root), Some(false));
    }

    #[tokio::test]
    async fn supervisor_detects_a_finished_feed_even_with_another_running() {
        let mut tasks = tokio::task::JoinSet::new();
        tasks.spawn(std::future::pending::<()>());
        check_feed_tasks(&mut tasks).unwrap();
        tasks.spawn(async {});
        tokio::time::timeout(Duration::from_secs(2), async {
            while check_feed_tasks(&mut tasks).is_ok() {
                tokio::task::yield_now().await;
            }
        })
        .await
        .unwrap();
        assert_eq!(tasks.len(), 1);
    }
}
