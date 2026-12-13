//! G2 宿主业务接口；持久消费者与视图会话分离。
use crate::{
    alert_store::{self, Channel},
    alerts::{MarketKey, PriceKind, Rule},
    market,
    network::{self, NetworkConfig},
    store::{err, AppResult, Store},
    widgets, Core,
};
use rusqlite::{params, Connection};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::{
    borrow::Cow,
    collections::{HashMap, HashSet},
    sync::{atomic::Ordering, Arc, Mutex},
    time::{Duration, Instant},
};
use tauri::{AppHandle, Manager};
use tokio_util::sync::CancellationToken;

type QuoteDelivery = (Instant, [market::ViewMark; 2]);
const QUOTE_DELIVERY_INTERVAL: Duration = Duration::from_millis(250);
const QUOTE_DELIVERY_HEARTBEAT: Duration = Duration::from_secs(5);

pub struct Subscription {
    pub owner: String,
    pub keys: Arc<HashSet<MarketKey>>,
    pub sequence: u64,
    delivery: Arc<tokio::sync::Mutex<Option<QuoteDelivery>>>,
    cancelled: CancellationToken,
}

impl Subscription {
    fn new(owner: &str, keys: HashSet<MarketKey>) -> Self {
        Self {
            owner: owner.into(),
            keys: Arc::new(keys),
            sequence: 0,
            delivery: Default::default(),
            cancelled: CancellationToken::new(),
        }
    }
}

impl Drop for Subscription {
    fn drop(&mut self) {
        self.cancelled.cancel();
    }
}
pub struct Service {
    pub feed: Arc<market::Feed>,
    pub spot: Arc<market::Feed>,
    pub charts: Arc<crate::market_history::History>,
    pub subscriptions: Mutex<HashMap<String, Subscription>>,
    pub network_ready: std::sync::atomic::AtomicBool,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct InstrumentSearch {
    query: String,
    market: Option<String>,
    #[serde(default)]
    exclude: Vec<MarketKey>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct CandleWaitRequest {
    id: u64,
    views: Vec<crate::market_history::ViewRequest>,
}

fn validate_instrument_keys(keys: &[MarketKey]) -> AppResult<()> {
    if keys.len() > 20 {
        return Err("LIMIT: 最多指定 20 个交易对".into());
    }
    keys.iter().try_for_each(MarketKey::validate)
}

impl Service {
    async fn next_quote_snapshot(
        &self,
        sessions: &widgets::Sessions,
        window: &str,
        token: &str,
        args: &Value,
    ) -> AppResult<Value> {
        let id = args["subscriptionId"]
            .as_str()
            .ok_or("INVALID_ARGUMENT: 缺少订阅标识")?;
        let (keys, delivery, cancelled) = {
            let sessions = sessions.0.lock().map_err(err)?;
            market_session(&sessions, window, token)?;
            let subscriptions = self.subscriptions.lock().map_err(err)?;
            let sub = subscriptions
                .get(id)
                .filter(|sub| sub.owner == token)
                .ok_or("SESSION_EXPIRED: 订阅已失效")?;
            (
                sub.keys.clone(),
                sub.delivery.clone(),
                sub.cancelled.clone(),
            )
        };
        let mut last = delivery
            .try_lock_owned()
            .map_err(|_| "BUSY: 已有等待中的报价请求")?;
        let mut futures = self.feed.view_updates.subscribe();
        let mut spot = self.spot.view_updates.subscribe();
        let mut earliest = last
            .as_ref()
            .map_or_else(Instant::now, |(sent, _)| *sent + QUOTE_DELIVERY_INTERVAL);
        let deadline = last
            .as_ref()
            .map_or_else(Instant::now, |(sent, _)| *sent + QUOTE_DELIVERY_HEARTBEAT);
        loop {
            tokio::select! { biased;
                _ = cancelled.cancelled() => return Err("SESSION_EXPIRED: 订阅已失效".into()),
                _ = tokio::time::sleep_until(earliest.into()) => {},
            }
            let now = Instant::now();
            let (futures_mark, futures_expiry) = self.feed.view_mark(&keys)?;
            let (spot_mark, spot_expiry) = self.spot.view_mark(&keys)?;
            let marks = [futures_mark, spot_mark];
            if now >= deadline
                || last
                    .as_ref()
                    .is_none_or(|(_, marks_before)| *marks_before != marks)
            {
                let response = self.poll(sessions, window, token, args)?;
                *last = Some((now, marks));
                return Ok(response);
            }
            // 只排队一个最新状态，连续行情合并在同一轮内。
            earliest = now + QUOTE_DELIVERY_INTERVAL;
            let next = deadline.min(now + futures_expiry.min(spot_expiry));
            tokio::select! { biased;
                _ = cancelled.cancelled() => return Err("SESSION_EXPIRED: 订阅已失效".into()),
                _ = tokio::time::sleep_until(next.into()) => {},
                _ = futures.changed() => {},
                _ = spot.changed() => {},
            }
        }
    }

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
    fn set_market_keys(&self, keys: &HashSet<MarketKey>) {
        for feed in self.feeds() {
            feed.desired.send_if_modified(|desired| {
                let next = keys.iter().filter(|key| key.market == feed.market);
                if next.clone().count() == desired.keys.len()
                    && desired
                        .keys
                        .iter()
                        .all(|key| key.market == feed.market && keys.contains(key))
                {
                    return false;
                }
                desired.keys = next.cloned().collect();
                true
            });
        }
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
        let keys: Option<Vec<MarketKey>> = args
            .get("keys")
            .map(|keys| serde_json::from_value(keys.clone()).map_err(err))
            .transpose()?;
        if let Some(keys) = &keys {
            validate_instrument_keys(keys)?;
        }
        for feed in self.feeds() {
            if keys
                .as_ref()
                .is_none_or(|keys| keys.iter().any(|key| key.market == feed.market))
            {
                feed.request_catalog();
            }
        }
        self.instrument_directory(known, keys.as_deref())
    }

    fn instrument_directory(
        &self,
        known: Option<&Value>,
        keys: Option<&[MarketKey]>,
    ) -> AppResult<Value> {
        let perpetual = self.feed.state.lock().map_err(err)?;
        let spot = self.spot.state.lock().map_err(err)?;
        let version =
            known.map(|_| format!("{}:{}", perpetual.catalog_revision, spot.catalog_revision));
        if let Some(version) = version.as_ref() {
            if known.and_then(Value::as_str) == Some(version.as_str()) {
                return Ok(json!({"version":version}));
            }
        }
        let perpetual_catalog = perpetual.catalog.clone();
        let spot_catalog = spot.catalog.clone();
        drop(spot);
        drop(perpetual);
        let items: Vec<_> = if let Some(keys) = keys {
            keys.iter()
                .filter_map(|key| {
                    let catalog = if key.market == "spot" {
                        &spot_catalog
                    } else {
                        &perpetual_catalog
                    };
                    market::find_sorted_contract(catalog, &key.symbol)
                })
                .collect()
        } else {
            perpetual_catalog
                .iter()
                .chain(spot_catalog.iter())
                .collect()
        };
        Ok(match version {
            Some(version) => json!({"version":version,"items":items}),
            None => json!(items),
        })
    }

    fn search_instruments(&self, args: Value) -> AppResult<Value> {
        const LIMIT: usize = 100;
        let search: InstrumentSearch = serde_json::from_value(args).map_err(err)?;
        validate_instrument_keys(&search.exclude)?;
        if search.query.len() > 120
            || search.query.chars().count() > 40
            || search
                .market
                .as_deref()
                .is_some_and(|market| !matches!(market, "spot" | "usd_m"))
        {
            return Err("INVALID_ARGUMENT: 交易对搜索条件无效".into());
        }
        let query = search.query.trim().replace('/', "").to_uppercase();
        let excluded = search
            .exclude
            .iter()
            .map(|key| (key.market.as_str(), key.symbol.as_str()))
            .collect::<HashSet<_>>();
        let uses = |market: &str| {
            search
                .market
                .as_deref()
                .is_none_or(|choice| choice == market)
        };
        for feed in self.feeds().into_iter().filter(|feed| uses(feed.market)) {
            feed.request_catalog();
        }
        let perpetual = self.feed.state.lock().map_err(err)?;
        let spot = self.spot.state.lock().map_err(err)?;
        let ready = (!uses("usd_m") || !perpetual.catalog.is_empty())
            && (!uses("spot") || !spot.catalog.is_empty());
        let perpetual_catalog = perpetual.catalog.clone();
        let spot_catalog = spot.catalog.clone();
        drop(spot);
        drop(perpetual);
        let mut items: Vec<_> = perpetual_catalog
            .iter()
            .chain(spot_catalog.iter())
            .filter(|entry| {
                entry.status == "TRADING"
                    && uses(&entry.market)
                    && !excluded.contains(&(entry.market.as_str(), entry.symbol.as_str()))
                    && (entry.symbol.contains(&query) || entry.base_asset.contains(&query))
            })
            .collect();
        fn rank<'a>(entry: &'a market::Contract, query: &str) -> (bool, bool, &'a str, bool) {
            (
                entry.symbol != query,
                entry.quote_asset != "USDT",
                &entry.symbol,
                entry.market != "usd_m",
            )
        }
        let compare =
            |a: &&market::Contract, b: &&market::Contract| rank(a, &query).cmp(&rank(b, &query));
        if items.len() > LIMIT {
            items.select_nth_unstable_by(LIMIT, compare);
            items.truncate(LIMIT);
        }
        items.sort_unstable_by(compare);
        Ok(json!({"ready":ready,"items":items}))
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
            .find(|(_, sub)| sub.owner == owner && *sub.keys == keys)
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
    subscriptions.insert(id.clone(), Subscription::new(owner, keys));
    Ok(id)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn warm_watchlist_only_reloads_for_committed_relevant_changes() {
        let store = Store::open(
            std::env::temp_dir().join(format!("souldesk-warm-watchlist-{}", uuid::Uuid::new_v4())),
        )
        .unwrap();
        let writer = Store::open_market_worker(store.root.clone(), "warm-watchlist-test").unwrap();
        let mut warm = WarmWatchlist::default();
        let read = |warm: &WarmWatchlist| warm.read_changes(&store.db.lock().unwrap()).unwrap();
        warm = read(&warm).unwrap();
        assert!(warm.requests.is_empty());
        assert!(warm.quotes.is_empty());

        {
            let db = writer.db.lock().unwrap();
            db.execute_batch(
                r#"INSERT INTO widget_packages VALUES('local.souldesk.market','{}','market','market');
                 INSERT INTO widget_instances(id,package_id,settings)
                   VALUES('market','local.souldesk.market','{}');
                 INSERT INTO app_settings VALUES('panel_layout:market','{}');
                 UPDATE widget_instances SET storage='{"chartPeriod":"4h"}',width=300
                   WHERE id='market';"#,
            )
            .unwrap();
        }
        assert!(read(&warm).is_none());

        {
            let db = writer.db.lock().unwrap();
            let tx = db.unchecked_transaction().unwrap();
            tx.execute("INSERT INTO watchlist VALUES('market','BTCUSDT',0)", [])
                .unwrap();
            assert!(read(&warm).is_none());
            tx.commit().unwrap();
        }
        warm = read(&warm).unwrap();
        let periods = |requests: &[crate::market_history::ViewRequest]| -> Vec<String> {
            requests
                .iter()
                .map(|request| request.interval.clone())
                .collect()
        };
        assert_eq!(periods(&warm.requests), ["5m"]);
        let btc = HashSet::from([
            MarketKey::binance("BTCUSDT", PriceKind::Last),
            MarketKey::binance("BTCUSDT", PriceKind::Mark),
        ]);
        assert_eq!(warm.quotes, btc);
        let select_runs = || {
            store
                .db
                .lock()
                .unwrap()
                .prepare_cached(WATCHLIST_KEYS_SQL)
                .unwrap()
                .get_status(rusqlite::StatementStatus::Run)
        };
        let before = select_runs();
        for _ in 0..60 {
            assert!(read(&warm).is_none());
        }
        assert_eq!(select_runs(), before);
        for _ in 0..60 {
            watchlist_keys(&store).unwrap();
        }
        assert_eq!(select_runs(), before + 60);

        {
            let db = writer.db.lock().unwrap();
            let tx = db.unchecked_transaction().unwrap();
            tx.execute("DELETE FROM watchlist", []).unwrap();
            tx.rollback().unwrap();
            db.execute(
                "UPDATE widget_instances SET settings='{}' WHERE id='market'",
                [],
            )
            .unwrap();
        }
        assert!(read(&warm).is_none());

        writer
            .db
            .lock()
            .unwrap()
            .execute(
                "UPDATE widget_instances SET settings=?1 WHERE id='market'",
                [r#"{"rangeHours":24}"#],
            )
            .unwrap();
        warm = read(&warm).unwrap();
        assert_eq!(periods(&warm.requests), ["30m"]);

        writer
            .db
            .lock()
            .unwrap()
            .execute(
                "UPDATE widget_instances SET visible=0 WHERE id='market'",
                [],
            )
            .unwrap();
        warm = read(&warm).unwrap();
        assert!(warm.requests.is_empty());
        assert_eq!(warm.quotes, btc);

        crate::store::save_panel_groups(
            &writer.db.lock().unwrap(),
            &crate::panel::Groups::default(),
        )
        .unwrap();
        warm = read(&warm).unwrap();
        assert!(warm.requests.is_empty());
        assert_eq!(warm.quotes, btc);

        writer
            .db
            .lock()
            .unwrap()
            .execute(
                "UPDATE widget_instances SET visible=1,location='panel' WHERE id='market'",
                [],
            )
            .unwrap();
        warm = read(&warm).unwrap();
        assert_eq!(periods(&warm.requests), ["30m"]);

        writer
            .db
            .lock()
            .unwrap()
            .execute("DELETE FROM widget_instances WHERE id='market'", [])
            .unwrap();
        let removed = read(&warm).unwrap();
        assert!(removed.requests.is_empty());
        assert!(removed.quotes.is_empty());
    }

    #[test]
    fn detail_prefetch_uses_the_chart_period_and_visible_window() {
        let key = MarketKey::binance("BTCUSDT", PriceKind::Last);
        let request = |settings, storage| detail_history_request(key.clone(), &settings, &storage);
        let default = request(json!({}), json!({"chartPeriod":"unknown"}));
        assert_eq!((default.interval.as_str(), default.limit), ("1h", 99));
        let custom = request(
            json!({"maPeriods":"5、 60，100"}),
            json!({"chartPeriod":"4h","chartIndicatorTemplate":"ema-three-channels"}),
        );
        assert_eq!((custom.interval.as_str(), custom.limit), ("4h", 163));
        let invalid = request(json!({"maPeriods":"100,100"}), json!({"chartPeriod":"15m"}));
        assert_eq!((invalid.interval.as_str(), invalid.limit), ("15m", 99));
        let template = request(
            json!({"maPeriods":"5,10,30"}),
            json!({"chartPeriod":"1d","chartIndicatorTemplate":"ema-three-channels"}),
        );
        assert_eq!((template.interval.as_str(), template.limit), ("1d", 499));
    }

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
            .update_catalog(vec![perpetual]);
        let perpetual_only = service
            .instruments(&json!({"knownVersion":empty["version"]}))
            .unwrap();
        assert_eq!(perpetual_only["items"].as_array().unwrap().len(), 1);
        service
            .spot
            .state
            .lock()
            .unwrap()
            .update_catalog(vec![spot.clone()]);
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
            .update_catalog(vec![spot.clone()]);
        assert_eq!(
            service.instruments(&cached).unwrap(),
            json!({"version":both["version"]})
        );
        spot.status = "BREAK".into();
        service
            .spot
            .state
            .lock()
            .unwrap()
            .update_catalog(vec![spot]);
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
    #[tokio::test]
    async fn quote_delivery_waits_for_changes_and_rejects_revoked_sessions() {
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
                    Subscription::new(token, HashSet::from([MarketKey::spot("BTCUSDT")])),
                ),
                (
                    "other".into(),
                    Subscription::new("another-session", HashSet::new()),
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
        assert_eq!(
            service
                .next_quote_snapshot(&sessions, "main", token, &owned)
                .await
                .unwrap()["sequence"],
            3
        );
        let waiting = service.next_quote_snapshot(&sessions, "main", token, &owned);
        tokio::pin!(waiting);
        assert!(
            tokio::time::timeout(Duration::from_millis(350), &mut waiting)
                .await
                .is_err()
        );
        assert!(service
            .next_quote_snapshot(&sessions, "main", token, &owned)
            .await
            .unwrap_err()
            .starts_with("BUSY"));
        service.spot.reconnect();
        let response = tokio::time::timeout(Duration::from_secs(1), &mut waiting)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(response["sequence"], 4);
        assert_eq!(
            response["data"]["marketStatus"]["spot"]["status"],
            "reconnecting"
        );

        let waiting = service.next_quote_snapshot(&sessions, "main", token, &owned);
        tokio::pin!(waiting);
        assert!(
            tokio::time::timeout(Duration::from_millis(350), &mut waiting)
                .await
                .is_err()
        );
        service.subscriptions.lock().unwrap().remove("owned");
        assert!(tokio::time::timeout(Duration::from_secs(1), &mut waiting)
            .await
            .unwrap()
            .unwrap_err()
            .starts_with("SESSION_EXPIRED"));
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
            .update_catalog(vec![market::Contract {
                symbol: "BTCUSDT".into(),
                base_asset: "BTC".into(),
                quote_asset: "USDT".into(),
                market: "spot".into(),
                contract_type: "SPOT".into(),
                status: "TRADING".into(),
                tick_size: "0.01".into(),
            }]);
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
    let db = store.db.lock().map_err(err)?;
    watchlist_keys_in(&db)
}

const WATCHLIST_KEYS_SQL: &str = "SELECT DISTINCT symbol FROM watchlist";

fn watchlist_keys_in(db: &Connection) -> AppResult<HashSet<MarketKey>> {
    let mut keys = HashSet::new();
    let mut q = db.prepare_cached(WATCHLIST_KEYS_SQL).map_err(err)?;
    for row in q.query_map([], |r| r.get::<_, String>(0)).map_err(err)? {
        let item = WatchItem::decode(row.map_err(err)?)?;
        keys.extend(item.keys());
    }
    Ok(keys)
}

fn watch_trend(settings: &Value, key: MarketKey) -> crate::market_history::ViewRequest {
    let hours = match settings["rangeHours"].as_u64() {
        Some(value @ (1 | 4 | 6 | 8 | 12 | 24 | 72 | 168)) => value,
        _ => 4,
    };
    let (interval, minutes) = match hours {
        1 => ("1m", 1),
        4 | 6 | 8 => ("5m", 5),
        12 => ("15m", 15),
        24 => ("30m", 30),
        72 => ("1h", 60),
        _ => ("4h", 240),
    };
    crate::market_history::ViewRequest {
        key,
        interval: interval.into(),
        limit: ((hours * 60).div_ceil(minutes) + 2) as u16,
        known_revision: None,
        tail_updates: false,
    }
}

fn detail_history_request(
    key: MarketKey,
    settings: &Value,
    storage: &Value,
) -> crate::market_history::ViewRequest {
    let period = match storage["chartPeriod"].as_str() {
        Some(value @ ("1m" | "5m" | "15m" | "30m" | "1h" | "4h" | "1d")) => value,
        _ => "1h",
    };
    // 对齐详情页的初始视口和均线预留，避免网页接管时再次请求同一批 K 线。
    let limit = if period == "1d" && storage["chartIndicatorTemplate"] == "ema-three-channels" {
        499
    } else {
        let longest = || {
            let value = settings["maPeriods"].as_str()?.trim();
            let separators = [',', '，', '、'];
            if value.starts_with(separators) || value.ends_with(separators) {
                return None;
            }
            let mut seen = HashSet::new();
            for part in value
                .split(|c: char| c.is_whitespace() || separators.contains(&c))
                .filter(|part| !part.is_empty())
            {
                let number = part.parse::<u16>().ok()?;
                if !part.bytes().all(|b| b.is_ascii_digit())
                    || !(1..=200).contains(&number)
                    || !seen.insert(number)
                    || seen.len() > 6
                {
                    return None;
                }
            }
            seen.into_iter().max()
        };
        99.max(64 + longest().unwrap_or(30).max(20) - 1)
    };
    crate::market_history::ViewRequest {
        key,
        interval: period.into(),
        limit,
        known_revision: None,
        tail_updates: false,
    }
}

fn detail_preferences(store: &Store, instance: &str) -> AppResult<(Value, Value, String)> {
    let (settings, storage, version): (String, String, String) = store
        .db
        .lock()
        .map_err(err)?
        .query_row(
            "SELECT i.settings,i.storage,json_extract(p.manifest,'$.version')
             FROM widget_instances i JOIN widget_packages p ON p.id=i.package_id
             WHERE i.id=?1 AND p.id=?2",
            params![instance, crate::alert_notice::MARKET_PACKAGE],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
        )
        .map_err(err)?;
    Ok((
        serde_json::from_str(&settings).map_err(err)?,
        serde_json::from_str(&storage).map_err(err)?,
        version,
    ))
}

pub(crate) fn prepare_market_detail(
    app: &AppHandle,
    id: &str,
    key: MarketKey,
    allow_preview: bool,
) -> Option<crate::market_history::ViewRequest> {
    let core = app.state::<Core>();
    if core.market_role.is_notifier() {
        return None;
    }
    let (settings, storage, version) = detail_preferences(&core.store, id).ok()?;
    let request = detail_history_request(key, &settings, &storage);
    // 0.3.38 的详情画布报告实际绘制，允许宿主立即交接。
    let preview = allow_preview
        && widgets::version(&version).is_ok_and(|version| version.as_slice() >= &[0, 3, 38]);
    let store = core.store.clone();
    let charts = core.business.charts.clone();
    let feed = core.business.feed_for(&request.key.market).clone();
    let wait_for_cache = preview
        && store.root.join("market-cache.sqlite").is_file()
        && charts
            .frame_candles(&feed, &request, None)
            .is_ok_and(|rows| rows.len() < 2);
    let (finished, wait) = if wait_for_cache {
        let (finished, wait) = std::sync::mpsc::sync_channel(1);
        (Some(finished), Some(wait))
    } else {
        (None, None)
    };
    let prefetch = request.clone();
    tauri::async_runtime::spawn(async move {
        let known = feed.state.lock().is_ok_and(|state| {
            market::find_sorted_contract(&state.catalog, &prefetch.key.symbol)
                .is_some_and(|contract| contract.status == "TRADING")
        });
        // 内存序列与修复请求由宿主共用。详情握手前无需额外订阅实时流。
        let _ = charts.view(store, feed, None, prefetch, known, true).await;
        if let Some(finished) = finished {
            let _ = finished.send(());
        }
    });
    if let Some(wait) = wait {
        // 最多短等本地缓存入内存。历史 REST 在共用视图的后台任务中执行。
        let _ = wait.recv_timeout(Duration::from_millis(35));
    }
    preview.then_some(request)
}

fn chart_snapshot(core: &Core, instance: &str, key: MarketKey) -> AppResult<Value> {
    key.validate()?;
    let (settings, storage, _) = detail_preferences(&core.store, instance)?;
    let feed = core.business.feed_for(&key.market);
    let request = detail_history_request(key, &settings, &storage);
    let mut keys = HashSet::from([MarketKey {
        price_kind: PriceKind::Last,
        ..request.key.clone()
    }]);
    if request.key.market == "usd_m" {
        keys.insert(MarketKey {
            price_kind: PriceKind::Mark,
            ..request.key.clone()
        });
    }
    let mut quotes = feed.snapshot_for(&keys)?;
    let series = core.business.charts.first_view(feed, &request)?;
    Ok(json!({
        "period": request.interval,
        "limit": request.limit,
        "template": storage["chartIndicatorTemplate"].as_str(),
        "maPeriods": settings["maPeriods"].as_str(),
        "quotes": quotes["quotes"].take(),
        "series": series,
    }))
}

const WARM_TRENDS: usize = 24;

pub(crate) fn install_warm_watchlist_revision(db: &Connection) -> AppResult<()> {
    let tx = db.unchecked_transaction().map_err(err)?;
    tx.execute_batch(
        "CREATE TABLE IF NOT EXISTS market_warm_revision(
            id INTEGER PRIMARY KEY CHECK(id=1), revision INTEGER NOT NULL);
         INSERT INTO market_warm_revision VALUES(1,0) ON CONFLICT DO NOTHING;
         CREATE TRIGGER IF NOT EXISTS market_warm_watchlist_added AFTER INSERT ON watchlist
           BEGIN UPDATE market_warm_revision SET revision=revision+1 WHERE id=1; END;
         CREATE TRIGGER IF NOT EXISTS market_warm_watchlist_removed AFTER DELETE ON watchlist
           BEGIN UPDATE market_warm_revision SET revision=revision+1 WHERE id=1; END;
         CREATE TRIGGER IF NOT EXISTS market_warm_watchlist_changed AFTER UPDATE ON watchlist
           WHEN old.instance_id IS NOT new.instance_id OR old.symbol IS NOT new.symbol
             OR old.position IS NOT new.position
           BEGIN UPDATE market_warm_revision SET revision=revision+1 WHERE id=1; END;
         CREATE TRIGGER IF NOT EXISTS market_warm_instance_changed
           AFTER UPDATE OF settings,location,visible,package_id ON widget_instances
           WHEN (old.package_id='local.souldesk.market' OR new.package_id='local.souldesk.market')
             AND (old.settings IS NOT new.settings OR old.location IS NOT new.location
               OR old.visible IS NOT new.visible OR old.package_id IS NOT new.package_id)
           BEGIN UPDATE market_warm_revision SET revision=revision+1 WHERE id=1; END;
         CREATE TRIGGER IF NOT EXISTS market_warm_groups_added AFTER INSERT ON app_settings
           WHEN new.key='panel_groups'
           BEGIN UPDATE market_warm_revision SET revision=revision+1 WHERE id=1; END;
         CREATE TRIGGER IF NOT EXISTS market_warm_groups_removed AFTER DELETE ON app_settings
           WHEN old.key='panel_groups'
           BEGIN UPDATE market_warm_revision SET revision=revision+1 WHERE id=1; END;
         CREATE TRIGGER IF NOT EXISTS market_warm_groups_changed AFTER UPDATE ON app_settings
           WHEN (old.key='panel_groups' OR new.key='panel_groups')
             AND (old.key IS NOT new.key OR old.value IS NOT new.value)
           BEGIN UPDATE market_warm_revision SET revision=revision+1 WHERE id=1; END;",
    )
    .map_err(err)?;
    tx.commit().map_err(err)
}

#[derive(Default)]
pub(crate) struct WarmWatchlist {
    revision: Option<u64>,
    quotes: HashSet<MarketKey>,
    requests: Vec<crate::market_history::ViewRequest>,
}

impl WarmWatchlist {
    fn read_changes(&self, db: &Connection) -> AppResult<Option<Self>> {
        fn revision(db: &Connection) -> AppResult<u64> {
            db.prepare_cached("SELECT revision FROM market_warm_revision WHERE id=1")
                .and_then(|mut query| query.query_row([], |row| row.get(0)))
                .map_err(err)
        }

        if Some(revision(db)?) == self.revision {
            return Ok(None);
        }
        // 版本和自选配置读同一个快照，另一进程可以在两个查询之间提交。
        let tx = db.unchecked_transaction().map_err(err)?;
        let next = Self {
            revision: Some(revision(&tx)?),
            quotes: watchlist_keys_in(&tx)?,
            requests: warm_watchlist(&tx)?,
        };
        tx.commit().map_err(err)?;
        Ok(Some(next))
    }

    fn refresh(&mut self, core: &Core) -> AppResult<()> {
        let changes = {
            let db = core.store.db.lock().map_err(err)?;
            self.read_changes(&db)
        };
        let changes = match changes {
            Ok(changes) => changes,
            Err(error) => {
                // 预热设置损坏时仍刷新独立的报价集合。
                self.quotes = watchlist_keys(&core.store)?;
                return Err(error);
            }
        };
        if let Some(next) = changes {
            self.quotes = next.quotes;
            if self.requests != next.requests {
                // 握手前就登记常驻序列。用户视图的短期订阅独立续约。
                for feed in core.business.feeds() {
                    feed.candles.set_warm(
                        next.requests
                            .iter()
                            .filter(|request| request.key.market == feed.market),
                    )?;
                }
                self.requests = next.requests;
            }
            self.revision = next.revision;
        }
        Ok(())
    }
}

fn warm_watchlist(db: &Connection) -> AppResult<Vec<crate::market_history::ViewRequest>> {
    let groups = crate::store::panel_groups(db)?;
    let mut query = db
        .prepare_cached(
            "SELECT i.id,i.location,i.settings,w.symbol FROM widget_instances i
         JOIN watchlist w ON w.instance_id=i.id
         WHERE i.package_id='local.souldesk.market' AND i.visible=1
         ORDER BY w.position,i.id",
        )
        .map_err(err)?;
    let rows = query
        .query_map([], |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, String>(2)?,
                row.get::<_, String>(3)?,
            ))
        })
        .map_err(err)?;
    let mut prioritized = Vec::new();
    let mut other = Vec::new();
    for row in rows {
        let (id, location, settings, item) = row.map_err(err)?;
        let item = WatchItem::decode(item)?;
        let key = item.key(PriceKind::Last);
        key.validate()?;
        let settings = serde_json::from_str(&settings).map_err(err)?;
        let request = watch_trend(&settings, key);
        if location == "desktop" || groups.contains(&id) {
            prioritized.push(request);
        } else {
            other.push(request);
        }
    }
    let mut requests: Vec<crate::market_history::ViewRequest> = Vec::new();
    for request in prioritized.into_iter().chain(other) {
        if let Some(existing) = requests
            .iter_mut()
            .find(|item| item.key == request.key && item.interval == request.interval)
        {
            existing.limit = existing.limit.max(request.limit);
        } else if requests.len() < WARM_TRENDS {
            requests.push(request);
        }
    }
    Ok(requests)
}

async fn warm_trends(
    core: &Core,
    requests: &[crate::market_history::ViewRequest],
) -> AppResult<()> {
    core.business.charts.trim_idle_views(Instant::now())?;
    let mut jobs = Vec::with_capacity(requests.len());
    for feed in core.business.feeds() {
        let catalog = feed.state.lock().map_err(err)?;
        jobs.extend(
            requests
                .iter()
                .filter(|request| request.key.market == feed.market)
                .map(|request| {
                    let known = market::find_sorted_contract(&catalog.catalog, &request.key.symbol)
                        .is_some_and(|entry| entry.status == "TRADING");
                    core.business.charts.view(
                        core.store.clone(),
                        feed.clone(),
                        None,
                        request.clone(),
                        known,
                        false,
                    )
                }),
        );
    }
    futures_util::future::try_join_all(jobs).await?;
    Ok(())
}

pub(crate) fn prepare_market_start(core: &Core, watchlist: &mut WarmWatchlist) -> AppResult<()> {
    let warmed = watchlist.refresh(core);
    let mut keys = Cow::Borrowed(&watchlist.quotes);
    if !core.market_role.is_desktop() {
        keys.to_mut().extend(rule_keys(&core.store)?);
    }
    core.business.set_market_keys(&keys);
    warmed
}

pub(crate) fn rule_keys(store: &Store) -> AppResult<HashSet<MarketKey>> {
    let db = store.db.lock().map_err(err)?;
    Ok(alert_store::active_rule_keys(&db)?.collect())
}
fn active_contract(service: &Service, key: &MarketKey) -> AppResult<()> {
    key.validate()?;
    let feed = service.feed_for(&key.market);
    feed.request_catalog();
    if !feed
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

fn watchlist_configuration(store: &Store, instance: &str) -> AppResult<(Value, Vec<WatchItem>)> {
    let db = store.db.lock().map_err(err)?;
    let settings: String = db
        .query_row(
            "SELECT settings FROM widget_instances WHERE id=?1",
            [instance],
            |row| row.get(0),
        )
        .map_err(err)?;
    Ok((
        serde_json::from_str(&settings).map_err(err)?,
        watch_items_in(&db, instance)?,
    ))
}

pub(crate) fn watchlist_trends(
    store: &Store,
    instance: &str,
) -> AppResult<(Value, Vec<(String, crate::market_history::ViewRequest)>)> {
    let (settings, items) = watchlist_configuration(store, instance)?;
    let trends = items
        .into_iter()
        .map(|item| {
            let request = watch_trend(&settings, item.key(PriceKind::Last));
            let name = if item.alias.is_empty() {
                item.symbol
            } else {
                item.alias
            };
            (name, request)
        })
        .collect();
    Ok((settings, trends))
}

pub(crate) async fn prime_watchlist_from_disk(
    core: &Core,
    requests: Vec<crate::market_history::ViewRequest>,
) -> AppResult<()> {
    let work = requests.into_iter().map(|request| {
        let feed = core.business.feed_for(&request.key.market).clone();
        core.business
            .charts
            .view(core.store.clone(), feed, None, request, false, false)
    });
    futures_util::future::try_join_all(work).await?;
    Ok(())
}

pub(crate) fn watchlist_snapshot(core: &Core, instance: &str) -> AppResult<Value> {
    let (settings, items) = watchlist_configuration(&core.store, instance)?;
    let keys = items
        .iter()
        .map(|item| item.key(PriceKind::Last))
        .collect::<Vec<_>>();
    let quotes = core.business.snapshot(&keys.iter().cloned().collect())?;
    let directory = core
        .business
        .instrument_directory(Some(&Value::Null), Some(&keys))?;
    let mut series = Vec::with_capacity(items.len());
    for item in &items {
        let request = watch_trend(&settings, item.key(PriceKind::Last));
        if let Some(snapshot) = core
            .business
            .charts
            .first_view(core.business.feed_for(&request.key.market), &request)?
        {
            series.push(snapshot);
        }
    }
    Ok(
        json!({"settings":settings,"items":items,"quotes":quotes,"series":series,"directory":directory}),
    )
}

pub async fn gateway(
    app: &AppHandle,
    window: &str,
    token: &str,
    method: &str,
    args: Value,
) -> AppResult<Value> {
    let core = app.state::<Core>();
    if method == "market.openChart" {
        let key = serde_json::from_value(args).map_err(err)?;
        let require = || {
            widgets::require_capability(&core.store, &core.sessions, window, token, "market.chart")
        };
        let instance = require()?;
        if window.strip_prefix("detail-") != Some(instance.as_str()) {
            return Err("CAPABILITY_DENIED: 当前窗口不是该实例的 K 线详情".into());
        }
        let value = chart_snapshot(&core, &instance, key)?;
        require()?;
        return Ok(value);
    }
    if matches!(method, "market.openWatchlist" | "market.surfacePainted") {
        if !args.is_null() {
            return Err("INVALID_ARGUMENT: 行情首屏消息不需要参数".into());
        }
        if method == "market.surfacePainted" {
            return widgets::with_capability(
                &core.store,
                &core.sessions,
                window,
                token,
                "market.chart",
                |session| {
                    crate::windows::market_painted(app, window, &session.instance)?;
                    Ok(Value::Null)
                },
            );
        }
        let instance = widgets::require_capability(
            &core.store,
            &core.sessions,
            window,
            token,
            "market.chart",
        )?;
        let value = watchlist_snapshot(&core, &instance)?;
        widgets::require_capability(&core.store, &core.sessions, window, token, "market.chart")?;
        return Ok(value);
    }
    if matches!(
        method,
        "market.viewCandles" | "market.nextCandles" | "market.cancelCandles"
    ) {
        let require = || {
            widgets::require_capability(&core.store, &core.sessions, window, token, "market.chart")
        };
        require()?;
        if method == "market.cancelCandles" {
            let id = args.as_u64().ok_or("INVALID_ARGUMENT: 缺少 K 线更新标识")?;
            core.business.charts.view_waits.cancel(token, Some(id))?;
            return Ok(Value::Null);
        }
        let (wait_id, requests): (_, Vec<crate::market_history::ViewRequest>) =
            if method == "market.nextCandles" {
                let request: CandleWaitRequest = serde_json::from_value(args).map_err(err)?;
                (Some(request.id), request.views)
            } else {
                (None, serde_json::from_value(args).map_err(err)?)
            };
        if requests.len() > 20 {
            return Err("LIMIT: 图表视图最多请求20组 K 线".into());
        }
        if requests.is_empty() {
            return Ok(json!([]));
        }
        let mut series = HashSet::new();
        let mut views = Vec::with_capacity(requests.len());
        for mut request in requests {
            request.validate()?;
            if !series.insert((request.key.clone(), request.interval.clone())) {
                return Err("INVALID_ARGUMENT: 图表序列重复".into());
            }
            if core
                .integration
                .as_ref()
                .is_some_and(crate::integration::Config::market_full_view_rows)
            {
                request.tail_updates = false;
            }
            let feed = core.business.feed_for(&request.key.market).clone();
            let known = feed
                .state
                .lock()
                .map_err(err)?
                .catalog
                .iter()
                .any(|entry| entry.symbol == request.key.symbol);
            views.push((feed, request, known));
        }
        let snapshots = || {
            futures_util::future::try_join_all(views.iter().map(|(feed, request, known)| {
                core.business.charts.view(
                    core.store.clone(),
                    feed.clone(),
                    Some(token),
                    request.clone(),
                    *known,
                    window.starts_with("detail-"),
                )
            }))
        };
        let values = if let Some(id) = wait_id {
            let wait = core.business.charts.view_waits.begin(token, id)?;
            require()?;
            let listeners = views
                .iter()
                .map(|(feed, request, _)| feed.candles.updates.listen(request))
                .collect::<AppResult<Vec<_>>>()?;
            let start = tokio::time::Instant::now();
            let deliver = async {
                let first = snapshots().await?;
                if first.iter().any(|view| view["rows"].is_array()) {
                    return Ok(first);
                }
                let earliest_live = start + Duration::from_secs(1);
                let mut changes = listeners
                    .into_iter()
                    .map(|listener| listener.changed(earliest_live))
                    .collect::<futures_util::stream::FuturesUnordered<_>>();
                use futures_util::StreamExt;
                let deadline = start + Duration::from_secs(5);
                let mut pending = first.iter().any(|view| view["backfilling"] == true);
                loop {
                    tokio::select! {
                        _ = changes.next() => break,
                        _ = tokio::time::sleep_until(deadline) => break,
                        _ = tokio::time::sleep(Duration::from_secs(1)), if pending => {
                            let retry = snapshots().await?;
                            pending = retry.iter().any(|view| view["backfilling"] == true);
                            if !pending || retry.iter().any(|view| view["rows"].is_array()) {
                                return Ok(retry);
                            }
                        }
                    }
                }
                snapshots().await
            };
            tokio::select! { biased;
                _ = wait.cancelled() => return Ok(Value::Null),
                values = deliver => values?,
            }
        } else {
            snapshots().await?
        };
        require()?;
        return Ok(json!(values));
    }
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
    if method == "market.next" {
        return core
            .business
            .next_quote_snapshot(&core.sessions, window, token, &args)
            .await;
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
        "market.catalog" => {
            let feed = &core.business.feed;
            feed.request_catalog();
            let catalog = feed.state.lock().map_err(err)?.catalog.clone();
            Ok(json!(catalog.as_ref()))
        }
        "market.instruments" => core.business.instruments(&args),
        "market.searchInstruments" => core.business.search_instruments(args),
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
        let core = market_app.state::<Core>();
        let store = core.store.clone();
        if let Some(config) = core
            .integration
            .as_ref()
            .filter(|c| c.market_recovery_proxy().is_some())
        {
            feed.trace_recovery_prices.store(true, Ordering::Relaxed);
            feed.skip_recovery_prices
                .store(config.market_stream_only_recovery(), Ordering::Relaxed);
            feed.skip_startup_prices.store(
                std::env::args().any(|arg| arg == "--market-stream-only-startup"),
                Ordering::Relaxed,
            );
        }
        if core
            .integration
            .as_ref()
            .is_some_and(crate::integration::Config::market_serial_handshake)
        {
            feed.serial_handshake.store(true, Ordering::Relaxed);
        }
        if core
            .integration
            .as_ref()
            .and_then(crate::integration::Config::market_startup_catalog)
            == Some(false)
        {
            feed.ignore_startup_catalog.store(true, Ordering::Relaxed);
        }
        if let Some(port) = core
            .integration
            .as_ref()
            .and_then(crate::integration::Config::market_view_fixture)
        {
            let origin = format!("http://127.0.0.1:{port}");
            core.business.charts.set_isolation_origin(&origin);
            let endpoints = market::Endpoints {
                time: format!("{origin}/time"),
                catalog: format!("{origin}/exchangeInfo"),
                ws: format!("ws://127.0.0.1:{port}/stream"),
                last_prices: None,
            };
            market::run_endpoints(feed, rx, tx, endpoints, Some(store)).await;
        } else {
            market::run_shared(feed, rx, tx, Some(store)).await;
        }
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
    // 包括丢弃旧代次、异步补查和事务提交。只有任务确实推进才改变进度。
    let mut step = 0u64;
    loop {
        feed.consumer_step.store(step, Ordering::Relaxed);
        let Some(mut input) = inputs.recv().await else {
            break;
        };
        feed.consumer_step.store(step + 1, Ordering::Relaxed);
        step = step.wrapping_add(2);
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
pub fn start(app: &AppHandle, mut watchlist: WarmWatchlist) {
    let sweep_rest_samples = app
        .state::<Core>()
        .integration
        .as_ref()
        .and_then(crate::integration::Config::market_rest_cache_sweep)
        .unwrap_or(true);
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
            if sweep_rest_samples {
                core.business.charts.trim_expired_rest_samples();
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
            if let Err(error) = watchlist.refresh(&core) {
                core.report(error);
            }
            let refresh = || -> AppResult<()> {
                let mut keys = Cow::Borrowed(&watchlist.quotes);
                if !core.market_role.is_desktop() {
                    keys.to_mut().extend(rule_keys(&core.store)?);
                }
                let sessions = core.sessions.0.lock().map_err(err)?;
                let mut subs = core.business.subscriptions.lock().map_err(err)?;
                subs.retain(|_, s| sessions.contains_key(&s.owner));
                core.business
                    .charts
                    .view_waits
                    .retain(|owner| sessions.contains_key(owner));
                for feed in core.business.feeds() {
                    feed.candles
                        .retain_owners(|owner| sessions.contains_key(owner));
                }
                if !subs.is_empty() {
                    keys.to_mut()
                        .extend(subs.values().flat_map(|sub| sub.keys.iter().cloned()));
                }
                core.business.set_market_keys(&keys);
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
            if let Err(error) = warm_trends(&core, &watchlist.requests).await {
                core.report(error);
            }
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
            let source_now = core
                .business
                .feed
                .source_now()
                .or_else(|| core.business.spot.source_now());
            deliver_pending(&handle, source_now).await;
        }
    });
}

pub(crate) async fn deliver_pending(handle: &AppHandle, source_now: Option<u64>) {
    let jobs = match alert_store::pending_deliveries(&handle.state::<Core>().store, || source_now) {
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
