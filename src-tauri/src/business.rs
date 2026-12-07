//! G2 宿主业务接口；持久消费者与视图会话分离。
use crate::{
    alert_store::{self, Channel},
    alerts::{MarketKey, PriceKind, Rule},
    market,
    network::{self, NetworkConfig},
    store::{err, AppResult, Store},
    widgets, Core,
};
use rusqlite::params;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::{
    collections::{HashMap, HashSet},
    sync::{atomic::Ordering, Arc, Mutex},
};
use tauri::{AppHandle, Emitter, Manager};

pub struct Subscription {
    pub owner: String,
    pub keys: HashSet<MarketKey>,
    pub sequence: u64,
}
pub struct Service {
    pub feed: Arc<market::Feed>,
    pub spot: Arc<market::Feed>,
    pub charts: crate::market_history::History,
    pub subscriptions: Mutex<HashMap<String, Subscription>>,
    pub network_ready: std::sync::atomic::AtomicBool,
}
impl Service {
    fn poll(
        &self,
        sessions: &widgets::Sessions,
        window: &str,
        token: &str,
        args: &Value,
    ) -> AppResult<Value> {
        // 创建订阅时已校验清单。包升级或实例移除在同一会话锁下撤销令牌。
        let sessions = sessions.0.lock().map_err(err)?;
        market_session(&sessions, window, token)?;
        let id = args["subscriptionId"]
            .as_str()
            .ok_or("INVALID_ARGUMENT: 缺少订阅标识")?;
        let (keys, sequence) = {
            let mut subs = self.subscriptions.lock().map_err(err)?;
            let sub = subs
                .get_mut(id)
                .filter(|s| s.owner == token)
                .ok_or("SESSION_EXPIRED: 订阅已失效")?;
            sub.sequence += 1;
            (sub.keys.clone(), sub.sequence)
        };
        let snapshot = self.snapshot(&keys)?;
        Ok(json!({"subscriptionId":id,"sequence":sequence,"data":snapshot}))
    }

    pub fn feed_for(&self, market: &str) -> &Arc<market::Feed> {
        if market == "spot" {
            &self.spot
        } else {
            &self.feed
        }
    }
    fn feeds(&self) -> [&Arc<market::Feed>; 2] {
        [&self.feed, &self.spot]
    }
    pub fn reconnect(&self) {
        for feed in self.feeds() {
            feed.reconnect();
        }
    }

    fn instruments(&self, args: &Value) -> AppResult<Value> {
        let known = args.get("knownVersion");
        if known.is_some_and(|value| !value.is_null() && !value.is_string()) {
            return Err("INVALID_ARGUMENT: 行情目录版本无效".into());
        }
        let perpetual = self.feed.state.lock().map_err(err)?;
        let spot = self.spot.state.lock().map_err(err)?;
        let version =
            known.map(|_| format!("{}:{}", perpetual.catalog_revision, spot.catalog_revision));
        if let Some(version) = version.as_ref() {
            if known.and_then(Value::as_str) == Some(version.as_str()) {
                return Ok(json!({"version":version}));
            }
        }
        let items: Vec<_> = perpetual
            .catalog
            .iter()
            .chain(&spot.catalog)
            .cloned()
            .collect();
        drop(spot);
        drop(perpetual);
        Ok(match version {
            Some(version) => json!({"version":version,"items":items}),
            None => json!(items),
        })
    }

    fn snapshot(&self, keys: &HashSet<MarketKey>) -> AppResult<Value> {
        let mut result = self.feed.snapshot_for(keys)?;
        let spot = self.spot.snapshot_for(keys)?;
        let quotes = result["quotes"].as_array_mut().unwrap();
        quotes.extend(spot["quotes"].as_array().unwrap().iter().cloned());
        let mut tickers = serde_json::Map::new();
        for (market, snapshot) in [("usd_m", &result), ("spot", &spot)] {
            for (symbol, ticker) in snapshot["tickers"].as_object().unwrap() {
                if keys
                    .iter()
                    .any(|key| key.market == market && key.symbol == *symbol)
                {
                    let mut value = ticker.clone();
                    value["fresh"] = json!(
                        snapshot["status"] == "connected"
                            && snapshot["sourceNow"]
                                .as_u64()
                                .zip(ticker["time"].as_u64())
                                .is_some_and(|(now, time)| now.saturating_sub(time) <= 10_000)
                    );
                    tickers.insert(format!("{market}:{symbol}"), value);
                }
            }
        }
        result["marketStatus"] = json!({"usd_m":{"status":result["status"],"error":result["error"],"sourceNow":result["sourceNow"]},"spot":{"status":spot["status"],"error":spot["error"],"sourceNow":spot["sourceNow"]}});
        result["marketTickers"] = json!(tickers);
        Ok(result)
    }
}

fn market_session<'a>(
    sessions: &'a HashMap<String, widgets::Session>,
    window: &str,
    token: &str,
) -> AppResult<&'a widgets::Session> {
    let session = sessions
        .get(token)
        .filter(|s| s.window == window)
        .ok_or("SESSION_EXPIRED: 请重新加载组件")?;
    if session.preview.is_some() {
        return Err("CAPABILITY_DENIED: 试加载不启用真实行情及警报".into());
    }
    Ok(session)
}

fn subscribe_quotes(
    store: &Store,
    subscriptions: &mut HashMap<String, Subscription>,
    package: &str,
    owner: &str,
    keys: HashSet<MarketKey>,
) -> AppResult<String> {
    if package == crate::alert_notice::MARKET_PACKAGE {
        // 官方行情每个会话只有一组报价观察。确认超时后，同一组键复用原订阅。
        if let Some((id, _)) = subscriptions
            .iter()
            .find(|(_, sub)| sub.owner == owner && sub.keys == keys)
        {
            return Ok(id.clone());
        }
    }
    if subscriptions
        .values()
        .filter(|sub| sub.owner == owner)
        .count()
        >= 4
    {
        return Err("LIMIT: 每会话最多4个订阅".into());
    }
    ensure_capacity(store, subscriptions, keys.iter().cloned())?;
    let id = uuid::Uuid::new_v4().to_string();
    subscriptions.insert(
        id.clone(),
        Subscription {
            owner: owner.into(),
            keys,
            sequence: 0,
        },
    );
    Ok(id)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn instruments_returns_a_new_body_only_when_either_market_catalog_changes() {
        let service = Service {
            feed: market::Feed::new(NetworkConfig::Direct).0,
            spot: market::Feed::for_market(NetworkConfig::Direct, "spot").0,
            charts: Default::default(),
            subscriptions: Default::default(),
            network_ready: Default::default(),
        };
        let perpetual = market::Contract {
            symbol: "BTCUSDT".into(),
            base_asset: "BTC".into(),
            quote_asset: "USDT".into(),
            market: "usd_m".into(),
            contract_type: "PERPETUAL".into(),
            status: "TRADING".into(),
            tick_size: "0.1".into(),
        };
        let mut spot = market::Contract {
            market: "spot".into(),
            contract_type: "SPOT".into(),
            ..perpetual.clone()
        };
        let empty = service.instruments(&json!({"knownVersion":null})).unwrap();
        assert_eq!(empty["items"], json!([]));
        service
            .feed
            .state
            .lock()
            .unwrap()
            .update_catalog(&[perpetual]);
        let perpetual_only = service
            .instruments(&json!({"knownVersion":empty["version"]}))
            .unwrap();
        assert_eq!(perpetual_only["items"].as_array().unwrap().len(), 1);
        service
            .spot
            .state
            .lock()
            .unwrap()
            .update_catalog(std::slice::from_ref(&spot));
        let both = service
            .instruments(&json!({"knownVersion":perpetual_only["version"]}))
            .unwrap();
        assert_eq!(both["items"].as_array().unwrap().len(), 2);
        assert_eq!(service.instruments(&Value::Null).unwrap(), both["items"]);

        let cached = json!({"knownVersion":both["version"]});
        service
            .spot
            .state
            .lock()
            .unwrap()
            .update_catalog(std::slice::from_ref(&spot));
        assert_eq!(
            service.instruments(&cached).unwrap(),
            json!({"version":both["version"]})
        );
        spot.status = "BREAK".into();
        service.spot.state.lock().unwrap().update_catalog(&[spot]);
        let changed = service.instruments(&cached).unwrap();
        assert_ne!(changed["version"], both["version"]);
        assert_eq!(changed["items"][1]["status"], "BREAK");
        assert!(service.instruments(&json!({"knownVersion":3})).is_err());
    }

    #[test]
    fn market_subscription_retry_reuses_only_the_same_official_session_and_keys() {
        let store = Store::open(
            std::env::temp_dir().join(format!("souldesk-market-retry-{}", uuid::Uuid::new_v4())),
        )
        .unwrap();
        let mut subscriptions = HashMap::new();
        let package = crate::alert_notice::MARKET_PACKAGE;
        let spot = MarketKey::spot("BTCUSDT");
        let perpetual = MarketKey::binance("BTCUSDT", PriceKind::Last);
        let keys = HashSet::from([spot.clone(), perpetual.clone()]);
        let primary =
            subscribe_quotes(&store, &mut subscriptions, package, "primary", keys.clone()).unwrap();
        subscriptions.get_mut(&primary).unwrap().sequence = 3;
        let retry = subscribe_quotes(
            &store,
            &mut subscriptions,
            package,
            "primary",
            HashSet::from([perpetual, spot.clone()]),
        )
        .unwrap();
        assert_eq!(retry, primary);
        assert_eq!(subscriptions.len(), 1);
        assert_eq!(subscriptions[&primary].sequence, 3);
        let other =
            subscribe_quotes(&store, &mut subscriptions, package, "details", keys.clone()).unwrap();
        let changed = subscribe_quotes(
            &store,
            &mut subscriptions,
            package,
            "primary",
            HashSet::from([spot]),
        )
        .unwrap();
        assert_ne!(other, primary);
        assert_ne!(changed, primary);
        let legacy = subscribe_quotes(
            &store,
            &mut subscriptions,
            "local.fixture.market",
            "legacy",
            keys.clone(),
        )
        .unwrap();
        assert_ne!(
            legacy,
            subscribe_quotes(
                &store,
                &mut subscriptions,
                "local.fixture.market",
                "legacy",
                keys
            )
            .unwrap()
        );
    }
    #[test]
    fn market_poll_reuses_owned_subscription_and_rejects_revoked_session() {
        let store = Store::open(
            std::env::temp_dir().join(format!("souldesk-market-poll-{}", uuid::Uuid::new_v4())),
        )
        .unwrap();
        let mut manifest: Value =
            serde_json::from_str(include_str!("../../tests/fixtures/surface/manifest.json"))
                .unwrap();
        manifest["capabilities"] = json!(["market.read"]);
        let package = manifest["id"].as_str().unwrap();
        store
            .db
            .lock()
            .unwrap()
            .execute(
                "INSERT INTO widget_packages VALUES(?1,?2,'test','test')",
                params![package, manifest.to_string()],
            )
            .unwrap();
        let instance = widgets::create_instance(&store, package).unwrap();
        let sessions = widgets::Sessions::default();
        let active = widgets::open_session(&store, &sessions, "main", &instance).unwrap();
        let token = active["token"].as_str().unwrap();
        let service = Service {
            feed: market::Feed::new(NetworkConfig::Direct).0,
            spot: market::Feed::for_market(NetworkConfig::Direct, "spot").0,
            charts: Default::default(),
            subscriptions: Mutex::new(HashMap::from([
                (
                    "owned".into(),
                    Subscription {
                        owner: token.into(),
                        keys: HashSet::from([MarketKey::spot("BTCUSDT")]),
                        sequence: 0,
                    },
                ),
                (
                    "other".into(),
                    Subscription {
                        owner: "another-session".into(),
                        keys: HashSet::new(),
                        sequence: 0,
                    },
                ),
            ])),
            network_ready: Default::default(),
        };
        let owned = json!({"subscriptionId":"owned"});
        let other = json!({"subscriptionId":"other"});
        // 持有数据库锁时也能读已有订阅，避免把高频轮询重新耦合到清单查询。
        let db = store.db.lock().unwrap();
        assert!(service
            .poll(&sessions, "another-window", token, &owned)
            .is_err());
        assert!(service.poll(&sessions, "main", token, &other).is_err());
        assert_eq!(
            service.poll(&sessions, "main", token, &owned).unwrap()["sequence"],
            1
        );
        assert_eq!(
            service.poll(&sessions, "main", token, &owned).unwrap()["sequence"],
            2
        );
        drop(db);
        widgets::remove_instance(&store, &sessions, &instance).unwrap();
        assert!(service
            .poll(&sessions, "main", token, &owned)
            .unwrap_err()
            .starts_with("SESSION_EXPIRED"));
    }

    #[test]
    fn mixed_watchlist_retains_legacy_items_and_same_symbol_market_identity() {
        let store = Store::open(
            std::env::temp_dir().join(format!("souldesk-market-mixed-{}", uuid::Uuid::new_v4())),
        )
        .unwrap();
        {
            let db = store.db.lock().unwrap();
            db.execute(
                "INSERT INTO widget_packages VALUES('test','{}','test','test')",
                [],
            )
            .unwrap();
            db.execute(
                "INSERT INTO widget_instances(id,package_id,settings) VALUES('market','test','{}')",
                [],
            )
            .unwrap();
            db.execute("INSERT INTO watchlist VALUES('market','BTCUSDT',0)", [])
                .unwrap();
        }
        let mut items = watch_items(&store, "market").unwrap();
        assert_eq!(items[0].market, "usd_m");
        items.insert(
            0,
            WatchItem {
                market: "spot".into(),
                symbol: "BTCUSDT".into(),
                alias: "现货观察".into(),
            },
        );
        save_watch_items(&store, "market", &items, None).unwrap();
        let read = watch_items(&store, "market").unwrap();
        assert_eq!((&*read[0].market, &*read[0].alias), ("spot", "现货观察"));
        assert_eq!(watchlist(&store, "market").unwrap(), vec!["BTCUSDT"]);
        assert_eq!(
            persistent_keys(&store).unwrap(),
            HashSet::from([
                MarketKey::spot("BTCUSDT"),
                MarketKey::binance("BTCUSDT", PriceKind::Last),
                MarketKey::binance("BTCUSDT", PriceKind::Mark)
            ])
        );
        save_watchlist(&store, "market", &[]).unwrap();
        assert_eq!(
            persistent_keys(&store).unwrap(),
            HashSet::from([MarketKey::spot("BTCUSDT")])
        );
    }

    #[test]
    fn watchlist_waits_for_a_background_writer_and_rejects_a_stale_list() {
        let store = Store::open(std::env::temp_dir().join(format!(
            "souldesk-watchlist-conflict-{}",
            uuid::Uuid::new_v4()
        )))
        .unwrap();
        store
            .db
            .lock()
            .unwrap()
            .execute_batch(
                "INSERT INTO widget_packages VALUES('test','{}','test','test');
             INSERT INTO widget_instances(id,package_id,settings) VALUES('market','test','{}');
             INSERT INTO watchlist VALUES('market','BTCUSDT',0);",
            )
            .unwrap();
        let original = watch_items(&store, "market").unwrap();
        let mut next = original.clone();
        next.push(WatchItem::legacy("ETHUSDT"));
        let worker = Store::open_market_worker(store.root.clone(), "watchlist-test").unwrap();
        let (locked, acquire) = std::sync::mpsc::channel();
        std::thread::scope(|scope| {
            scope.spawn(|| {
                let mut db = worker.db.lock().unwrap();
                let tx = db
                    .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)
                    .unwrap();
                tx.execute("INSERT INTO app_settings VALUES('worker-test','1')", [])
                    .unwrap();
                locked.send(()).unwrap();
                std::thread::sleep(std::time::Duration::from_millis(60));
                tx.commit().unwrap();
            });
            acquire.recv().unwrap();
            save_watch_items(&store, "market", &next, Some(&original)).unwrap();
        });
        let mut stale = original.clone();
        stale[0].alias = "别名".into();
        let error = save_watch_items(&store, "market", &stale, Some(&original)).unwrap_err();
        assert!(error.starts_with("WATCHLIST_CONFLICT"));
        assert_eq!(watch_items(&store, "market").unwrap(), next);
    }

    #[tokio::test]
    async fn live_context_rechecks_a_quote_that_expired_while_waiting_for_replay() {
        let (feed, _, tx, mut input) = market::Feed::new(NetworkConfig::Direct);
        let now = crate::store::now_ms();
        let key = MarketKey::binance("BTCUSDT", PriceKind::Last);
        market::isolation_quote(&feed, &tx, &key, "100", now - 9_000, 1, Some(1))
            .await
            .unwrap();
        let first = input.recv().await.unwrap();
        assert!(current_quote_context(&feed, &first).is_some());
        // 用后续源时钟样本推进有效期，无需等待真实网络或墙钟。
        market::isolation_quote(&feed, &tx, &key, "99", now + 2_000, 2, Some(2))
            .await
            .unwrap();
        assert!(current_quote_context(&feed, &first).is_none());
        assert!(current_quote_context(&feed, &input.recv().await.unwrap()).is_some());
    }

    #[tokio::test]
    async fn market_reconnect_replays_proven_touches_and_keeps_each_unproven_gap() {
        use crate::alerts::{Condition, Direction, Mode};
        use crate::market_replay::{history, read_checkpoint, Session};
        use std::time::Duration;

        for (market, key) in [
            ("spot", MarketKey::spot("BTCUSDT")),
            ("usd_m", MarketKey::binance("BTCUSDT", PriceKind::Last)),
        ] {
            let store = Arc::new(
                Store::open(std::env::temp_dir().join(format!(
                    "souldesk-market-reconnect-{}",
                    uuid::Uuid::new_v4()
                )))
                .unwrap(),
            );
            let rule = Rule {
                id: uuid::Uuid::new_v4().to_string(),
                revision: 1,
                name: "断线期间触价".into(),
                key: key.clone(),
                direction: Direction::Up,
                threshold: "100".into(),
                mode: Mode::Repeat,
                condition: Condition::Cross,
                notification_channel: Default::default(),
                cooldown_ms: 0,
                enabled: true,
                notification: true,
                sound: false,
            };
            alert_store::save_rule(&store, &rule, None).unwrap();
            let recovery = Session::begin(&store, true).unwrap();
            let since = crate::store::now_ms().saturating_sub(1_000);
            let fixture = store.root.join("market-runtime");
            std::fs::create_dir_all(&fixture).unwrap();
            std::fs::write(
                fixture.join("recovery-trades.json"),
                json!([
                    {"a":10,"p":"99","T":since},
                    {"a":11,"p":"101","T":since+100},
                    {"a":12,"p":"99","T":since+200},
                ])
                .to_string(),
            )
            .unwrap();
            let (feed, _, tx, inputs) = market::Feed::for_market(NetworkConfig::Direct, market);
            let consumer = tokio::spawn(consume_feed(
                store.clone(),
                feed.clone(),
                inputs,
                Some(Arc::new(recovery)),
            ));
            let wait_until_committed = |time| {
                let store = &store;
                let key = &key;
                async move {
                    tokio::time::timeout(Duration::from_secs(3), async {
                        loop {
                            if read_checkpoint(store, key)
                                .unwrap()
                                .is_some_and(|saved| saved.time == time)
                            {
                                return;
                            }
                            tokio::time::sleep(Duration::from_millis(10)).await;
                        }
                    })
                    .await
                    .unwrap();
                }
            };
            for (time, id) in [
                (since, 10),
                (since + 300, 13),
                (since + 600, 16),
                (since + 900, 19),
            ] {
                feed.generation.fetch_add(1, Ordering::SeqCst);
                market::isolation_quote(&feed, &tx, &key, "99", time, 1, Some(id))
                    .await
                    .unwrap();
                wait_until_committed(time).await;
            }
            drop(tx);
            consumer.await.unwrap();

            let alerts = alert_store::list_events(&store, 0, 10).unwrap();
            assert_eq!(alerts.len(), 1);
            assert_eq!(alerts[0]["replayed"], true);
            assert_eq!(alerts[0]["sourceUtcMs"], since + 100);
            assert_eq!(alerts[0]["observedPrice"], "101");
            let gaps = history(&store).unwrap();
            assert_eq!(gaps.len(), 2);
            assert_eq!(gaps[0]["fromUtcMs"], since + 600);
            assert_eq!(gaps[0]["toUtcMs"], since + 900);
            assert_eq!(gaps[1]["fromUtcMs"], since + 300);
            assert_eq!(gaps[1]["toUtcMs"], since + 600);
        }
    }

    #[tokio::test]
    async fn market_stale_quotes_replay_only_verified_trades_without_reconnecting() {
        use crate::alerts::{Condition, Direction, Mode};
        use crate::market_replay::{history, read_checkpoint, Session};
        use std::time::Duration;

        for key in [
            MarketKey::spot("BTCUSDT"),
            MarketKey::binance("BTCUSDT", PriceKind::Last),
            MarketKey::binance("BTCUSDT", PriceKind::Mark),
        ] {
            let store = Arc::new(
                Store::open(
                    std::env::temp_dir()
                        .join(format!("souldesk-market-stale-{}", uuid::Uuid::new_v4())),
                )
                .unwrap(),
            );
            alert_store::save_rule(
                &store,
                &Rule {
                    id: uuid::Uuid::new_v4().to_string(),
                    revision: 1,
                    name: "过期报价补查".into(),
                    key: key.clone(),
                    direction: Direction::Up,
                    threshold: "100".into(),
                    mode: Mode::Repeat,
                    condition: Condition::Cross,
                    notification_channel: Default::default(),
                    cooldown_ms: 0,
                    enabled: true,
                    notification: true,
                    sound: false,
                },
                None,
            )
            .unwrap();
            let replayable = key.price_kind == PriceKind::Last;
            let (feed, _, tx, inputs) = market::Feed::for_alerts(
                NetworkConfig::Direct,
                if key.market == "spot" {
                    "spot"
                } else {
                    "usd_m"
                },
            );
            let consumer = tokio::spawn(consume_feed(
                store.clone(),
                feed.clone(),
                inputs,
                Some(Arc::new(Session::begin(&store, true).unwrap())),
            ));
            let since = crate::store::now_ms() - 8_000;
            let touched = since + 100;
            let resumed = since + 12_000;
            let fixture = store.root.join("market-runtime");
            std::fs::create_dir_all(&fixture).unwrap();
            std::fs::write(
                fixture.join("recovery-trades.json"),
                json!([{"a":10,"p":"99","T":since},{"a":11,"p":"101","T":touched}]).to_string(),
            )
            .unwrap();
            market::isolation_quote(&feed, &tx, &key, "99", since, 1, replayable.then_some(10))
                .await
                .unwrap();
            tokio::time::timeout(Duration::from_secs(2), async {
                while read_checkpoint(&store, &key).unwrap().is_none() {
                    tokio::time::sleep(Duration::from_millis(5)).await;
                }
            })
            .await
            .unwrap();
            let (stage, mut staged) = tokio::sync::mpsc::channel(2);
            market::isolation_quote(
                &feed,
                &stage,
                &key,
                "101",
                touched,
                2,
                replayable.then_some(11),
            )
            .await
            .unwrap();
            market::isolation_quote(
                &feed,
                &stage,
                &key,
                "99",
                resumed,
                3,
                replayable.then_some(12),
            )
            .await
            .unwrap();
            let expired = staged.recv().await.unwrap();
            let mut fresh = staged.recv().await.unwrap();
            assert!(current_quote_context(&feed, &expired).is_none());
            assert!(current_quote_context(&feed, &fresh).is_some());
            if key.market == "spot" {
                // 连接读取器已过滤过期帧，只传递缺口时间。
                fresh.skipped_stale = Some(touched);
            } else {
                // 帧在等待后台消费时变得过期。
                tx.send(expired).await.unwrap();
            }
            tx.send(fresh).await.unwrap();
            drop(tx);
            consumer.await.unwrap();
            assert_eq!(feed.generation.load(Ordering::SeqCst), 0);
            assert_eq!(
                read_checkpoint(&store, &key).unwrap().unwrap().time,
                resumed
            );
            let alerts = alert_store::list_events(&store, 0, 10).unwrap();
            let gaps = history(&store).unwrap();
            if replayable {
                assert_eq!(alerts.len(), 1);
                assert_eq!(alerts[0]["replayed"], true);
                assert_eq!(alerts[0]["sourceUtcMs"], touched);
                assert!(gaps.is_empty());
            } else {
                assert!(alerts.is_empty());
                assert_eq!(gaps.len(), 1);
                assert_eq!(gaps[0]["fromUtcMs"], since);
                assert_eq!(gaps[0]["toUtcMs"], resumed);
            }
        }
    }
    #[test]
    fn more_than_200_rules_share_spot_feed_and_keep_recovery_and_cooldown() {
        use crate::alerts::{Clock, Context, Direction, Mode, Observation};
        let store = Store::open(
            std::env::temp_dir().join(format!("souldesk-market-alerts-{}", uuid::Uuid::new_v4())),
        )
        .unwrap();
        let service = Service {
            feed: market::Feed::new(NetworkConfig::Direct).0,
            spot: market::Feed::for_market(NetworkConfig::Direct, "spot").0,
            charts: Default::default(),
            subscriptions: Default::default(),
            network_ready: Default::default(),
        };
        service
            .spot
            .state
            .lock()
            .unwrap()
            .catalog
            .push(market::Contract {
                symbol: "BTCUSDT".into(),
                base_asset: "BTC".into(),
                quote_asset: "USDT".into(),
                market: "spot".into(),
                contract_type: "SPOT".into(),
                status: "TRADING".into(),
                tick_size: "0.01".into(),
            });
        let key = MarketKey::spot("BTCUSDT");
        for i in 0..205 {
            let rule = Rule {
                condition: Default::default(),
                notification_channel: Default::default(),
                id: uuid::Uuid::new_v4().to_string(),
                revision: 1,
                name: format!("现货 {i}"),
                key: key.clone(),
                direction: Direction::Up,
                threshold: "100".into(),
                mode: Mode::Repeat,
                cooldown_ms: 1000,
                enabled: true,
                notification: false,
                sound: false,
            };
            save_market_rule(&store, &service, rule, None).unwrap();
        }
        assert_eq!(alert_store::list_rules(&store).unwrap().len(), 205);
        assert_eq!(
            persistent_keys(&store).unwrap(),
            HashSet::from([key.clone()])
        );
        let mut engine = alert_store::Engine::default();
        let mut observe = |market_key: &MarketKey, price: &str, t: u64, generation, recovered| {
            let now = 1_760_000_000_000 + t;
            engine
                .process(
                    &store,
                    &Observation {
                        key: market_key.clone(),
                        price: price.into(),
                        source_utc_ms: now,
                        received_mono_ms: t,
                        generation,
                        ordinal: t,
                        recovered,
                        valid: true,
                    },
                    Context {
                        clock: Clock {
                            utc_ms: now,
                            mono_ms: t,
                        },
                        generation,
                        source_now_utc_ms: now,
                    },
                )
                .unwrap()
        };
        assert!(observe(
            &MarketKey::binance("BTCUSDT", PriceKind::Last),
            "100",
            1,
            1,
            false
        )
        .is_empty());
        assert!(observe(&key, "99", 2, 1, false).is_empty());
        assert_eq!(observe(&key, "100", 3, 2, true).len(), 205);
        assert!(observe(&key, "99", 4, 2, false).is_empty());
        assert!(observe(&key, "100", 5, 2, false).is_empty());
        assert_eq!(observe(&key, "100", 1200, 2, false).len(), 205);
    }
    #[test]
    fn a_new_consumer_over_global_capacity_is_refused_before_persisting() {
        let store = Store::open(
            std::env::temp_dir().join(format!("souldesk-capacity-{}", uuid::Uuid::new_v4())),
        )
        .unwrap();
        {
            let db = store.db.lock().unwrap();
            db.execute(
                "INSERT INTO widget_packages VALUES('test','{}','test','test')",
                [],
            )
            .unwrap();
            for i in 0..16 {
                db.execute(
                    "INSERT INTO widget_instances(id,package_id,settings) VALUES(?1,'test','{}')",
                    [format!("instance-{i}")],
                )
                .unwrap();
            }
            for i in 0..299 {
                db.execute(
                    "INSERT INTO watchlist VALUES(?1,?2,?3)",
                    params![format!("instance-{}", i / 20), format!("S{i}USDT"), i % 20],
                )
                .unwrap();
            }
        }
        let (feed, _, _, _) = market::Feed::new(NetworkConfig::Direct);
        let service = Service {
            feed,
            spot: market::Feed::for_market(NetworkConfig::Direct, "spot").0,
            charts: Default::default(),
            subscriptions: Default::default(),
            network_ready: std::sync::atomic::AtomicBool::new(true),
        };
        assert_eq!(
            market::streams(&persistent_keys(&store).unwrap()).len(),
            899
        );
        assert!(
            save_watchlist_checked(&store, &service, "instance-15", &["NEWUSDT".into()]).is_err()
        );
        assert!(watchlist(&store, "instance-15").unwrap().is_empty());
        assert_eq!(
            market::streams(&persistent_keys(&store).unwrap()).len(),
            899
        );
    }
    #[test]
    fn removing_one_watchlist_keeps_other_instance_and_rule_consumers() {
        let store = Store::open(
            std::env::temp_dir().join(format!("souldesk-consumers-{}", uuid::Uuid::new_v4())),
        )
        .unwrap();
        {
            let db = store.db.lock().unwrap();
            db.execute(
                "INSERT INTO widget_packages VALUES('test','{}','test','test')",
                [],
            )
            .unwrap();
            for id in ["a", "b"] {
                db.execute(
                    "INSERT INTO widget_instances(id,package_id,settings) VALUES(?1,'test','{}')",
                    [id],
                )
                .unwrap();
            }
        }
        save_watchlist(&store, "a", &["BTCUSDT".into()]).unwrap();
        save_watchlist(&store, "b", &["BTCUSDT".into(), "ETHUSDT".into()]).unwrap();
        let r = Rule {
            condition: Default::default(),
            notification_channel: Default::default(),
            id: uuid::Uuid::new_v4().to_string(),
            revision: 1,
            name: "独立规则".into(),
            key: MarketKey::binance("SOLUSDT", PriceKind::Mark),
            direction: crate::alerts::Direction::Up,
            threshold: "100".into(),
            mode: crate::alerts::Mode::Once,
            cooldown_ms: 1000,
            enabled: true,
            notification: false,
            sound: false,
        };
        alert_store::save_rule(&store, &r, None).unwrap();
        save_watchlist(&store, "a", &[]).unwrap();
        assert_eq!(watchlist(&store, "b").unwrap(), vec!["BTCUSDT", "ETHUSDT"]);
        let keys = persistent_keys(&store).unwrap();
        assert_eq!(keys.len(), 5);
        assert!(keys.contains(&r.key));
        assert!(save_watchlist(&store, "b", &["BTCUSDT".into(), "BTCUSDT".into()]).is_err());
        assert_eq!(watchlist(&store, "b").unwrap().len(), 2);
        store
            .db
            .lock()
            .unwrap()
            .execute("DELETE FROM widget_instances", [])
            .unwrap();
        assert_eq!(persistent_keys(&store).unwrap(), HashSet::from([r.key]));
    }
}

pub fn resolve_network(value: &Value) -> AppResult<NetworkConfig> {
    if value["mode"] == "system" {
        network::system_proxy()
    } else {
        let c: NetworkConfig = serde_json::from_value(value.clone()).map_err(err)?;
        c.validate()?;
        Ok(c)
    }
}
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
struct WatchItem {
    market: String,
    symbol: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    alias: String,
}
impl WatchItem {
    fn legacy(symbol: &str) -> Self {
        Self {
            market: "usd_m".into(),
            symbol: symbol.into(),
            alias: String::new(),
        }
    }
    fn decode(value: String) -> AppResult<Self> {
        if value.starts_with('{') {
            serde_json::from_str(&value).map_err(err)
        } else {
            Ok(Self::legacy(&value))
        }
    }
    fn key(&self, price_kind: PriceKind) -> MarketKey {
        MarketKey {
            market: self.market.clone(),
            ..MarketKey::binance(&self.symbol, price_kind)
        }
    }
    fn keys(&self) -> impl Iterator<Item = MarketKey> + '_ {
        [PriceKind::Last, PriceKind::Mark]
            .into_iter()
            .filter(|kind| self.market == "usd_m" || *kind == PriceKind::Last)
            .map(|kind| self.key(kind))
    }
}
fn watch_items(store: &Store, instance: &str) -> AppResult<Vec<WatchItem>> {
    let db = store.db.lock().map_err(err)?;
    watch_items_in(&db, instance)
}
fn watch_items_in(db: &rusqlite::Connection, instance: &str) -> AppResult<Vec<WatchItem>> {
    let mut query = db
        .prepare("SELECT symbol FROM watchlist WHERE instance_id=?1 ORDER BY position")
        .map_err(err)?;
    let rows = query
        .query_map([instance], |r| r.get::<_, String>(0))
        .map_err(err)?;
    rows.map(|row| WatchItem::decode(row.map_err(err)?))
        .collect()
}
pub fn watchlist(store: &Store, instance: &str) -> AppResult<Vec<String>> {
    Ok(watch_items(store, instance)?
        .into_iter()
        .filter(|item| item.market == "usd_m")
        .map(|item| item.symbol)
        .collect())
}
pub fn save_watchlist(store: &Store, instance: &str, symbols: &[String]) -> AppResult<()> {
    let previous = watch_items(store, instance)?;
    let mut items = symbols
        .iter()
        .map(|symbol| {
            previous
                .iter()
                .find(|item| item.market == "usd_m" && item.symbol == *symbol)
                .cloned()
                .unwrap_or_else(|| WatchItem::legacy(symbol))
        })
        .collect::<Vec<_>>();
    items.extend(
        previous
            .iter()
            .filter(|item| item.market == "spot")
            .cloned(),
    );
    save_watch_items(store, instance, &items, Some(&previous))
}
fn save_watch_items(
    store: &Store,
    instance: &str,
    items: &[WatchItem],
    expected: Option<&[WatchItem]>,
) -> AppResult<()> {
    let distinct = items
        .iter()
        .map(|item| (&item.market, &item.symbol))
        .collect::<HashSet<_>>();
    if items.len() > 20 || distinct.len() != items.len() {
        return Err("INVALID_ARGUMENT: 自选最多20个不同标的".into());
    }
    for item in items {
        item.key(PriceKind::Last).validate()?;
        if item.alias.chars().count() > 32 || item.alias.chars().any(char::is_control) {
            return Err("INVALID_ARGUMENT: 显示别名无效".into());
        }
    }
    let mut db = store.db.lock().map_err(err)?;
    let tx = db
        .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)
        .map_err(err)?;
    let exists: bool = tx
        .query_row(
            "SELECT EXISTS(SELECT 1 FROM widget_instances WHERE id=?1)",
            [instance],
            |r| r.get(0),
        )
        .map_err(err)?;
    if !exists {
        return Err("SESSION_EXPIRED: 实例已移除".into());
    }
    if let Some(expected) = expected {
        if watch_items_in(&tx, instance)? != expected {
            return Err("WATCHLIST_CONFLICT: 自选已在其他窗口更新，请确认最新列表后重试".into());
        }
    }
    tx.execute("DELETE FROM watchlist WHERE instance_id=?1", [instance])
        .map_err(err)?;
    for (p, item) in items.iter().enumerate() {
        // 沿用位置表及旧版纯合约值，扩展市场或别名的条目使用结构化数据。
        let value = if item.market == "usd_m" && item.alias.is_empty() {
            item.symbol.clone()
        } else {
            serde_json::to_string(item).map_err(err)?
        };
        tx.execute(
            "INSERT INTO watchlist(instance_id,symbol,position) VALUES(?1,?2,?3)",
            params![instance, value, p],
        )
        .map_err(err)?;
    }
    tx.commit().map_err(err)
}

#[derive(Deserialize)]
#[serde(untagged)]
enum WatchItemsChange {
    Checked {
        #[serde(rename = "expectedItems")]
        expected: Vec<WatchItem>,
        items: Vec<WatchItem>,
    },
    Legacy(Vec<WatchItem>),
}
fn ensure_capacity(
    store: &Store,
    subscriptions: &HashMap<String, Subscription>,
    extra: impl IntoIterator<Item = MarketKey>,
) -> AppResult<()> {
    let mut keys = persistent_keys(store)?;
    for sub in subscriptions.values() {
        keys.extend(sub.keys.iter().cloned());
    }
    let count = |keys: &HashSet<MarketKey>, market_name| {
        market::streams(
            &keys
                .iter()
                .filter(|key| key.market == market_name)
                .cloned()
                .collect(),
        )
        .len()
    };
    let before = [count(&keys, "usd_m"), count(&keys, "spot")];
    keys.extend(extra);
    if [count(&keys, "usd_m"), count(&keys, "spot")]
        .into_iter()
        .zip(before)
        .any(|(next, current)| next > market::STREAM_LIMIT && next > current)
    {
        return Err("LIMIT: 新增消费者会超过对应市场的行情流上限".into());
    }
    Ok(())
}
fn save_watchlist_checked(
    store: &Store,
    service: &Service,
    instance: &str,
    symbols: &[String],
) -> AppResult<()> {
    let subs = service.subscriptions.lock().map_err(err)?;
    ensure_capacity(
        store,
        &subs,
        symbols.iter().flat_map(|s| {
            [
                MarketKey::binance(s, PriceKind::Last),
                MarketKey::binance(s, PriceKind::Mark),
            ]
        }),
    )?;
    save_watchlist(store, instance, symbols)
}
pub fn persistent_keys(store: &Store) -> AppResult<HashSet<MarketKey>> {
    let mut keys = watchlist_keys(store)?;
    keys.extend(rule_keys(store)?);
    Ok(keys)
}

fn watchlist_keys(store: &Store) -> AppResult<HashSet<MarketKey>> {
    let mut keys = HashSet::new();
    {
        let db = store.db.lock().map_err(err)?;
        let mut q = db
            .prepare("SELECT DISTINCT symbol FROM watchlist")
            .map_err(err)?;
        for row in q.query_map([], |r| r.get::<_, String>(0)).map_err(err)? {
            let item = WatchItem::decode(row.map_err(err)?)?;
            keys.extend(item.keys());
        }
    }
    Ok(keys)
}

pub(crate) fn rule_keys(store: &Store) -> AppResult<HashSet<MarketKey>> {
    Ok(alert_store::list_rules(store)?
        .into_iter()
        .filter(|(rule, state)| rule.enabled && !state.completed)
        .map(|(rule, _)| rule.key)
        .collect())
}
fn active_contract(service: &Service, key: &MarketKey) -> AppResult<()> {
    key.validate()?;
    if !service
        .feed_for(&key.market)
        .state
        .lock()
        .map_err(err)?
        .catalog
        .iter()
        .any(|c| c.symbol == key.symbol && c.status == "TRADING")
    {
        return Err("DATA_UNAVAILABLE: 标的不在当前可交易目录，请等待目录刷新".into());
    }
    Ok(())
}

fn save_market_rule(
    store: &Store,
    service: &Service,
    rule: Rule,
    expected: Option<u64>,
) -> AppResult<Value> {
    let subs = service.subscriptions.lock().map_err(err)?;
    if rule.enabled {
        active_contract(service, &rule.key)?;
        ensure_capacity(store, &subs, [rule.key.clone()])?;
    }
    alert_store::save_rule(store, &rule, expected)?;
    Ok(json!(rule))
}

pub async fn gateway(
    app: &AppHandle,
    window: &str,
    token: &str,
    method: &str,
    args: Value,
) -> AppResult<Value> {
    let core = app.state::<Core>();
    if matches!(
        method,
        "market.candles" | "market.openInterest" | "market.candleLive"
    ) {
        let require = || {
            widgets::require_capability(&core.store, &core.sessions, window, token, "market.chart")
        };
        require()?;
        if method == "market.candleLive" {
            let request: crate::market_history::LiveRequest =
                serde_json::from_value(args).map_err(err)?;
            request.key.validate()?;
            let feed = core.business.feed_for(&request.key.market);
            let state = feed.state.lock().map_err(err)?;
            if !request.release
                && !state
                    .catalog
                    .iter()
                    .any(|entry| entry.symbol == request.key.symbol)
            {
                return Err("DATA_UNAVAILABLE: 目录尚未确认该标的".into());
            }
            return core.business.charts.live(
                &core.store.root,
                &feed.candles,
                token,
                request,
                state.generation,
                state.status == "connected",
            );
        }
        let request: crate::market_history::Request = serde_json::from_value(args).map_err(err)?;
        request.key.validate()?;
        let feed = core.business.feed_for(&request.key.market);
        if !request.cached_only
            && !feed
                .state
                .lock()
                .map_err(err)?
                .catalog
                .iter()
                .any(|entry| entry.symbol == request.key.symbol)
        {
            return Err("DATA_UNAVAILABLE: 目录尚未确认该标的".into());
        }
        let config = feed.desired.borrow().network.clone();
        let value = core
            .business
            .charts
            .get(
                request,
                &config,
                method == "market.openInterest",
                &core.store,
                feed.source_now(),
            )
            .await?;
        require()?;
        if feed.desired.borrow().network != config {
            return Err("DATA_UNAVAILABLE: 网络配置已变化，请重试".into());
        }
        return Ok(value);
    }
    if method == "market.poll" {
        return core.business.poll(&core.sessions, window, token, &args);
    }
    let sessions = core.sessions.0.lock().map_err(err)?;
    let session = market_session(&sessions, window, token)?;
    let definition:String=core.store.db.lock().map_err(err)?.query_row("SELECT p.manifest FROM widget_instances i JOIN widget_packages p ON p.id=i.package_id WHERE i.id=?1",[&session.instance],|r|r.get(0)).map_err(err)?;
    let manifest: widgets::Manifest = serde_json::from_str(&definition).map_err(err)?;
    let capability = if method.starts_with("alerts.") {
        "alerts.manage"
    } else {
        "market.read"
    };
    if !manifest.capabilities.iter().any(|c| c == capability) {
        return Err(format!("CAPABILITY_DENIED: 未声明{capability}"));
    }
    let result = match method {
        "market.preferences" => {
            let patch = args
                .as_object()
                .filter(|value| {
                    !value.is_empty()
                        && value.keys().all(|key| {
                            matches!(key.as_str(), "layout" | "rangeHours" | "maPeriods")
                        })
                })
                .ok_or("INVALID_ARGUMENT: 行情设置字段无效")?;
            let db = core.store.db.lock().map_err(err)?;
            let saved: String = db
                .query_row(
                    "SELECT settings FROM widget_instances WHERE id=?1",
                    [&session.instance],
                    |row| row.get(0),
                )
                .map_err(err)?;
            let mut settings: Value = serde_json::from_str(&saved).map_err(err)?;
            settings
                .as_object_mut()
                .ok_or("STATE_INVALID: 组件设置无效")?
                .extend(patch.clone());
            widgets::validate_settings(&manifest.settings_schema, &settings)?;
            if settings
                .get("layout")
                .is_some_and(|value| !matches!(value.as_str(), Some("list" | "grid")))
                || settings.get("rangeHours").is_some_and(|value| {
                    !matches!(value.as_i64(), Some(1 | 4 | 6 | 8 | 12 | 24 | 72 | 168))
                })
            {
                return Err("INVALID_ARGUMENT: 行情布局或区间无效".into());
            }
            db.execute(
                "UPDATE widget_instances SET settings=?1 WHERE id=?2",
                params![settings.to_string(), session.instance],
            )
            .map_err(err)?;
            Ok(settings)
        }
        "market.catalog" => Ok(json!(core.business.feed.state.lock().map_err(err)?.catalog)),
        "market.instruments" => core.business.instruments(&args),
        "watchlist.get" => Ok(json!(watchlist(&core.store, &session.instance)?)),
        "watchlist.getItems" => Ok(json!(watch_items(&core.store, &session.instance)?)),
        "watchlist.setItems" => {
            let (items, expected) = match serde_json::from_value(args).map_err(err)? {
                WatchItemsChange::Checked { expected, items } => (items, Some(expected)),
                WatchItemsChange::Legacy(items) => (items, None),
            };
            let previous = watch_items(&core.store, &session.instance)?;
            for item in &items {
                if !previous
                    .iter()
                    .any(|old| old.market == item.market && old.symbol == item.symbol)
                {
                    active_contract(&core.business, &item.key(PriceKind::Last))?;
                }
            }
            let subs = core.business.subscriptions.lock().map_err(err)?;
            ensure_capacity(&core.store, &subs, items.iter().flat_map(WatchItem::keys))?;
            save_watch_items(&core.store, &session.instance, &items, expected.as_deref())?;
            Ok(json!(items))
        }
        "watchlist.set" => {
            let symbols: Vec<String> = serde_json::from_value(args).map_err(err)?;
            for symbol in &symbols {
                active_contract(&core.business, &MarketKey::binance(symbol, PriceKind::Last))?;
            }
            save_watchlist_checked(&core.store, &core.business, &session.instance, &symbols)?;
            Ok(json!(symbols))
        }
        "market.subscribe" => {
            let keys: Vec<MarketKey> = serde_json::from_value(args).map_err(err)?;
            if keys.len() > 40 {
                return Err("LIMIT: 单个订阅最多40个行情键".into());
            }
            let previous = watch_items(&core.store, &session.instance)?;
            for key in &keys {
                key.validate()?;
                if !previous
                    .iter()
                    .any(|item| item.market == key.market && item.symbol == key.symbol)
                {
                    active_contract(&core.business, key)?;
                }
            }
            let mut subs = core.business.subscriptions.lock().map_err(err)?;
            let id = subscribe_quotes(
                &core.store,
                &mut subs,
                &manifest.id,
                token,
                keys.into_iter().collect(),
            )?;
            Ok(json!({"subscriptionId":id}))
        }
        "market.unsubscribe" => {
            let id = args["subscriptionId"]
                .as_str()
                .ok_or("INVALID_ARGUMENT: 缺少订阅标识")?;
            let mut subs = core.business.subscriptions.lock().map_err(err)?;
            if subs.get(id).is_some_and(|s| s.owner != token) {
                return Err("CAPABILITY_DENIED: 订阅属于其他会话".into());
            }
            subs.remove(id);
            Ok(Value::Null)
        }
        "alerts.list" => Ok(json!(alert_store::list_rules(&core.store)?
            .into_iter()
            .map(|(rule, state)| json!({"rule":rule,"state":state}))
            .collect::<Vec<_>>())),
        "alerts.save" => {
            let rule: Rule = serde_json::from_value(args["rule"].clone()).map_err(err)?;
            save_market_rule(
                &core.store,
                &core.business,
                rule,
                args["expectedRevision"].as_u64(),
            )
        }
        "alerts.delete" => {
            alert_store::remove_rule(
                &core.store,
                args["id"].as_str().ok_or("缺少规则标识")?,
                args["revision"].as_u64().ok_or("缺少规则版本")?,
            )?;
            Ok(Value::Null)
        }
        "alerts.history" => Ok(json!(alert_store::list_events(
            &core.store,
            args["offset"].as_u64().unwrap_or(0),
            args["limit"].as_u64().unwrap_or(50).min(100) as u32
        )?)),
        "alerts.historySettings" => alert_store::history_settings(&core.store, args.get("days")),
        "alerts.historyClear" => Ok(json!({"cleared":alert_store::clear_history(&core.store)?})),
        "alerts.retry" => {
            let channel = match args["channel"].as_str() {
                Some("notification") => Channel::Notification,
                Some("sound") => return Err("INVALID_ARGUMENT: 行情铃声由灵动通知设置管理".into()),
                _ => return Err("INVALID_ARGUMENT: 递送渠道无效".into()),
            };
            alert_store::retry_delivery(
                &core.store,
                args["id"].as_str().ok_or("缺少事件标识")?,
                channel,
            )?;
            Ok(Value::Null)
        }
        _ => Err("METHOD_NOT_FOUND: 未知业务接口".into()),
    };
    drop(sessions);
    result
}

pub(crate) fn market_log_status(feed: &market::Feed, role: &str) -> AppResult<String> {
    #[derive(serde::Serialize)]
    struct Status<'a> {
        market: &'a str,
        role: &'a str,
        error: Option<&'a str>,
        generation: u64,
        status: &'a str,
        subscriptions: usize,
    }

    let state = feed.state.lock().map_err(err)?;
    serde_json::to_string(&Status {
        market: feed.market,
        role,
        error: state.error.as_deref(),
        generation: state.generation,
        status: &state.status,
        subscriptions: state.subscriptions,
    })
    .map_err(err)
}

pub(crate) fn start_feed(
    app: &AppHandle,
    feed: Arc<market::Feed>,
    rx: tokio::sync::watch::Receiver<market::Desired>,
    inputs: Option<market::AlertInputs>,
) {
    // 独立展示进程直接更新快照，警报由独立核心判断。同进程模式仍消费有界输入。
    let tx = inputs.map(|(tx, inputs)| {
        let store = app.state::<Core>().store.clone();
        tauri::async_runtime::spawn(consume_feed(store, feed.clone(), inputs, None));
        tx
    });
    let market_app = app.clone();
    tauri::async_runtime::spawn(async move {
        while !market_app
            .state::<Core>()
            .business
            .network_ready
            .load(Ordering::Acquire)
        {
            if feed.cancel.is_cancelled() {
                return;
            }
            tokio::time::sleep(std::time::Duration::from_secs(1)).await;
        }
        let store = market_app.state::<Core>().store.clone();
        market::run_shared(feed, rx, tx, Some(store)).await;
    });
}

pub(crate) async fn consume_feed(
    store: Arc<Store>,
    feed: Arc<market::Feed>,
    mut inputs: tokio::sync::mpsc::Receiver<market::Input>,
    recovery: Option<Arc<crate::market_replay::Session>>,
) {
    use crate::market_replay::Discontinuity;

    struct LiveCheckpoint {
        saved_at: std::time::Instant,
        generation: u64,
        data: crate::market_replay::Checkpoint,
    }
    let mut engine = alert_store::Engine::default();
    let mut maintenance = std::time::Instant::now();
    let mut checkpoints = HashMap::<MarketKey, LiveCheckpoint>::new();
    let mut stale_since = HashMap::<MarketKey, u64>::new();
    let report = |error: &str| {
        if let Err(log_error) = store.log("error", error) {
            eprintln!("行情后台：{error}（保存日志失败：{log_error}）");
        }
    };
    while let Some(mut input) = inputs.recv().await {
        if feed.cancel.is_cancelled() {
            break;
        }
        if input.observation.generation != feed.generation.load(Ordering::SeqCst) {
            continue;
        }
        let key = &input.observation.key;
        let rejected_at = input.observation.source_utc_ms;
        if let Some(since) = input.skipped_stale {
            remember_stale(&mut stale_since, key, since);
        }
        let Some(context) = current_quote_context(&feed, &input) else {
            if recovery.is_some() {
                remember_stale(&mut stale_since, key, rejected_at);
            }
            continue;
        };
        input.context = context;
        if maintenance.elapsed() > std::time::Duration::from_secs(30) {
            if let Err(e) = engine.retain_rules(&store) {
                report(&e);
            }
            if recovery.is_some() {
                if let Ok(keys) = rule_keys(&store) {
                    checkpoints.retain(|key, _| keys.contains(key));
                    stale_since.retain(|key, _| keys.contains(key));
                }
            }
            maintenance = std::time::Instant::now();
        }
        let last = checkpoints.get(key);
        let reconnect = last.filter(|last| last.generation != input.observation.generation);
        let skipped = stale_since.get(key).copied();
        input.observation.recovered |= reconnect.is_some() || skipped.is_some();
        let save_checkpoint = reconnect.is_some()
            || skipped.is_some()
            || last.is_none_or(|last| last.saved_at.elapsed().as_secs() >= 1);
        let mut progress = if let Some(recovery) = &recovery {
            let network = feed.desired.borrow().network.clone();
            let discontinuity = reconnect
                .filter(|prior| !prior.data.rules.is_empty())
                .map(|prior| Discontinuity::Reconnected(&prior.data))
                .or_else(|| {
                    skipped.map(|since| Discontinuity::Stale {
                        since,
                        baseline: last
                            .filter(|prior| !prior.data.rules.is_empty())
                            .map(|prior| &prior.data),
                    })
                });
            match recovery
                .prepare(
                    &store,
                    &input,
                    last.is_none(),
                    save_checkpoint,
                    &network,
                    discontinuity,
                )
                .await
            {
                Ok(progress) => Some(progress),
                Err(error) => {
                    report(&format!("行情补查断点读取失败：{error}"));
                    feed.reconnect();
                    continue;
                }
            }
        } else {
            None
        };
        // 补查期间收到了重连或退出时，丢弃过期的初始化结果。
        let _guard = feed.processing.lock().unwrap_or_else(|e| e.into_inner());
        if feed.cancel.is_cancelled()
            || input.observation.generation != feed.generation.load(Ordering::SeqCst)
        {
            continue;
        }
        let Some(context) = current_quote_context(&feed, &input) else {
            if recovery.is_some() {
                remember_stale(&mut stale_since, key, rejected_at);
            }
            continue;
        };
        match engine.process_live(&store, &input.observation, context, progress.as_mut()) {
            Ok(events) => {
                stale_since.remove(key);
                if let Some(progress) = progress {
                    let saved_at = last
                        .filter(|_| !save_checkpoint)
                        .map_or_else(std::time::Instant::now, |last| last.saved_at);
                    checkpoints.insert(
                        key.clone(),
                        LiveCheckpoint {
                            saved_at,
                            generation: input.observation.generation,
                            data: progress.checkpoint,
                        },
                    );
                }
                for event in events {
                    if let Err(e) = store.log(
                        "alert",
                        &format!(
                            "事件 {} {} {} {:?} {:?}",
                            event.id,
                            event.key.market,
                            event.key.symbol,
                            event.key.price_kind,
                            event.reason
                        ),
                    ) {
                        report(&e);
                    }
                }
            }
            Err(e) => {
                report(&format!("警报状态写入失败，停止行情代次：{e}"));
                feed.desired.send_modify(|d| d.reconnect += 1);
                feed.generation.fetch_add(1, Ordering::SeqCst);
            }
        }
    }
}

fn remember_stale(stale_since: &mut HashMap<MarketKey, u64>, key: &MarketKey, time: u64) {
    if let Some(since) = stale_since.get_mut(key) {
        *since = (*since).min(time);
    } else {
        stale_since.insert(key.clone(), time);
    }
}

fn current_quote_context(
    feed: &market::Feed,
    input: &market::Input,
) -> Option<crate::alerts::Context> {
    let context = crate::alerts::Context {
        clock: crate::alerts::Clock {
            utc_ms: crate::store::now_ms(),
            mono_ms: feed.origin.elapsed().as_millis() as u64,
        },
        source_now_utc_ms: feed.source_now()?,
        ..input.context
    };
    crate::alerts::quote_fresh(&input.observation, context).then_some(context)
}
pub fn start(app: &AppHandle) {
    let handle = app.clone();
    tauri::async_runtime::spawn(async move {
        let mut timer = tokio::time::interval(std::time::Duration::from_secs(1));
        // 每次只检查当前订阅和连接状态，跳过休眠期间错过的刷新。
        timer.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        let mut previous = [String::new(), String::new()];
        let mut last_history_cleanup: Option<std::time::Instant> = None;
        let mut prune_alert_backlog = false;
        loop {
            timer.tick().await;
            let core = handle.state::<Core>();
            if core.quitting.load(Ordering::Relaxed) {
                for feed in core.business.feeds() {
                    feed.cancel.cancel();
                }
                break;
            }
            let cleanup_due = last_history_cleanup.is_none_or(|at| at.elapsed().as_secs() >= 60);
            let now = crate::store::now_ms();
            if cleanup_due {
                last_history_cleanup = Some(std::time::Instant::now());
                if let Err(error) = crate::reminder_store::prune_island_history(&core.store, now) {
                    core.report(error);
                }
            }
            if !core.market_role.is_desktop() && (cleanup_due || prune_alert_backlog) {
                let source_now = core
                    .business
                    .feed
                    .source_now()
                    .or_else(|| core.business.spot.source_now());
                prune_alert_backlog =
                    match core
                        .reminders
                        .prune_alert_history(&core.store, now, source_now)
                    {
                        Ok(more) => more,
                        Err(error) => {
                            core.report(error);
                            false
                        }
                    };
            }
            // 多进程共用数据库时由 SQLite 自动回收，避免额外检查点与其他进程竞争。
            if cleanup_due && !core.market_role.is_desktop() {
                if let Err(error) = core.store.reclaim_idle_wal() {
                    core.report(error);
                }
            }
            let refresh = || -> AppResult<()> {
                let sessions = core.sessions.0.lock().map_err(err)?;
                let mut subs = core.business.subscriptions.lock().map_err(err)?;
                subs.retain(|_, s| sessions.contains_key(&s.owner));
                let mut keys = if core.market_role.is_desktop() {
                    watchlist_keys(&core.store)?
                } else {
                    persistent_keys(&core.store)?
                };
                for sub in subs.values() {
                    keys.extend(sub.keys.iter().cloned());
                }
                for feed in core.business.feeds() {
                    let market_keys = keys
                        .iter()
                        .filter(|key| key.market == feed.market)
                        .cloned()
                        .collect::<HashSet<_>>();
                    feed.desired.send_if_modified(|d| {
                        if d.keys == market_keys {
                            return false;
                        }
                        d.keys = market_keys;
                        true
                    });
                }
                Ok(())
            };
            if let Err(e) = refresh() {
                core.report(e);
            }
            for (feed, previous) in core.business.feeds().into_iter().zip(&mut previous) {
                let status = market_log_status(feed, "desktop");
                match status {
                    Ok(status) if *previous != status => {
                        if let Err(e) = core.store.log("market", &status) {
                            core.report(e);
                        }
                        *previous = status;
                    }
                    Err(e) => core.report(e),
                    _ => {}
                }
            }
            let _ = handle.emit("business:changed", ());
        }
    });
    if app.state::<Core>().market_role.is_desktop() {
        return;
    }
    let handle = app.clone();
    tauri::async_runtime::spawn(async move {
        loop {
            tokio::time::sleep(std::time::Duration::from_millis(500)).await;
            if handle.state::<Core>().quitting.load(Ordering::Relaxed) {
                break;
            }
            let core = handle.state::<Core>();
            let Some(source_now) = core
                .business
                .feed
                .source_now()
                .or_else(|| core.business.spot.source_now())
            else {
                continue;
            };
            deliver_pending(&handle, source_now).await;
        }
    });
}

pub(crate) async fn deliver_pending(handle: &AppHandle, source_now: u64) {
    let jobs = match alert_store::pending_deliveries(&handle.state::<Core>().store, source_now) {
        Ok(jobs) => jobs,
        Err(error) => {
            handle.state::<Core>().report(error);
            return;
        }
    };
    for event in jobs {
        let channel = Channel::Notification;
        match alert_store::claim_delivery(&handle.state::<Core>().store, &event.id, channel) {
            Ok(true) => {}
            Ok(false) => continue,
            Err(e) => {
                handle.state::<Core>().report(e);
                continue;
            }
        }
        let app = handle.clone();
        let id = event.id.clone();
        let outcome = tauri::async_runtime::spawn_blocking(move || {
            crate::alert_notice::deliver(&app, &event)
        })
        .await;
        let detail = format!("事件 {id} 渠道 {channel:?} 结果 {outcome:?}");
        let saved = match outcome {
            Ok(result) => {
                alert_store::finish_delivery(&handle.state::<Core>().store, &id, channel, result)
            }
            Err(e) => alert_store::finish_uncertain(
                &handle.state::<Core>().store,
                &id,
                channel,
                &format!("发送任务中断，系统结果不确定：{e}"),
            ),
        };
        if let Err(e) = saved {
            handle.state::<Core>().report(e);
        }
        if let Err(e) = handle.state::<Core>().store.log("delivery", &detail) {
            handle.state::<Core>().report(e);
        }
    }
}
