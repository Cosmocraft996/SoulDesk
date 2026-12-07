//! 币安 USD-M 公开行情：严格解析、共享订阅、连接代次与逐流恢复。
use crate::{
    alerts::{self, Clock, Context, MarketKey, Observation, PriceKind},
    network::{self, NetworkConfig},
    store::{err, now_ms, AppResult},
};
use futures_util::{SinkExt, StreamExt};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::{
    collections::{BTreeSet, HashMap, HashSet},
    sync::{
        atomic::{AtomicU64, Ordering},
        Arc, Mutex,
    },
    time::{Duration, Instant},
};
use tokio::sync::{mpsc, watch};
use tokio_tungstenite::tungstenite::Message;
use tokio_util::sync::CancellationToken;

pub(crate) const STREAM_LIMIT: usize = 900;
const CATALOG_MAX_AGE: Duration = Duration::from_secs(600);

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Contract {
    pub symbol: String,
    pub base_asset: String,
    pub quote_asset: String,
    pub market: String,
    pub contract_type: String,
    pub status: String,
    pub tick_size: String,
}

pub fn parse_catalog(text: &str) -> AppResult<Vec<Contract>> {
    parse_market_catalog(text, "usd_m")
}

fn parse_market_catalog(text: &str, market: &str) -> AppResult<Vec<Contract>> {
    let value: Value = serde_json::from_str(text).map_err(err)?;
    let symbols = value["symbols"]
        .as_array()
        .ok_or("PROTOCOL_CHANGED: 目录缺少symbols")?;
    let mut result = Vec::new();
    let mut seen = HashSet::new();
    for v in symbols {
        if market == "usd_m"
            && (v["quoteAsset"] != "USDT"
                || !matches!(
                    v["contractType"].as_str(),
                    Some("PERPETUAL" | "TRADIFI_PERPETUAL")
                ))
        {
            continue;
        }
        if market == "spot" && (v["isSpotTradingAllowed"] != true || v["status"] != "TRADING") {
            continue;
        }
        let symbol = v["symbol"]
            .as_str()
            .ok_or("PROTOCOL_CHANGED: 缺少合约代码")?;
        MarketKey::binance(symbol, PriceKind::Last).validate()?;
        if !seen.insert(symbol.to_owned()) {
            return Err("PROTOCOL_CHANGED: 目录合约重复".into());
        }
        let tick = v["filters"]
            .as_array()
            .and_then(|a| a.iter().find(|f| f["filterType"] == "PRICE_FILTER"))
            .and_then(|f| f["tickSize"].as_str())
            .ok_or("PROTOCOL_CHANGED: 缺少价格步长")?;
        alerts::parse_price(tick)?;
        result.push(Contract {
            symbol: symbol.into(),
            market: market.into(),
            quote_asset: v["quoteAsset"]
                .as_str()
                .ok_or("PROTOCOL_CHANGED: 缺少计价资产")?
                .into(),
            base_asset: v["baseAsset"]
                .as_str()
                .ok_or("PROTOCOL_CHANGED: 缺少基础资产")?
                .into(),
            contract_type: v["contractType"].as_str().unwrap_or("SPOT").into(),
            status: v["status"]
                .as_str()
                .ok_or("PROTOCOL_CHANGED: 缺少合约状态")?
                .into(),
            tick_size: tick.into(),
        });
    }
    if result.is_empty() {
        return Err("DATA_UNAVAILABLE: 无有效币安市场目录".into());
    }
    result.sort_by(|a, b| a.symbol.cmp(&b.symbol));
    Ok(result)
}

pub enum Parsed<P = String> {
    Session {
        event: String,
        value: Value,
    },
    ContractUpdate {
        symbol: String,
        status: String,
    },
    Price {
        key: MarketKey,
        price: P,
        time: u64,
        trade_id: Option<u64>,
    },
    Ticker {
        symbol: String,
        value: Value,
    },
}
pub fn parse_frame(
    text: &str,
    catalog: &[Contract],
    desired: &HashSet<MarketKey>,
) -> AppResult<Option<Parsed>> {
    let value = serde_json::from_str(text).map_err(err)?;
    parse_frame_with(
        &value,
        desired,
        "usd_m",
        |symbol| catalog.iter().find(|contract| contract.symbol == symbol),
        |raw, _| raw.to_owned(),
    )
}

fn find_sorted_contract<'a>(catalog: &'a [Contract], symbol: &str) -> Option<&'a Contract> {
    catalog
        .binary_search_by(|contract| contract.symbol.as_str().cmp(symbol))
        .ok()
        .map(|index| &catalog[index])
}

type LivePrice = (String, alerts::Price);

fn parse_market_frame(
    value: &Value,
    catalog: &[Contract],
    desired: &HashSet<MarketKey>,
    market: &str,
) -> AppResult<Option<Parsed<LivePrice>>> {
    parse_frame_with(
        value,
        desired,
        market,
        |symbol| find_sorted_contract(catalog, symbol),
        |raw, amount| (raw.to_owned(), amount),
    )
}

fn parse_frame_with<'a, P>(
    value: &Value,
    desired: &HashSet<MarketKey>,
    market: &str,
    find_contract: impl FnOnce(&str) -> Option<&'a Contract>,
    map_price: impl FnOnce(&str, alerts::Price) -> P,
) -> AppResult<Option<Parsed<P>>> {
    if value.get("id").is_some() {
        if value.get("code").is_some() {
            return Err("SUBSCRIBE_FAILED: 交易所拒绝订阅".into());
        }
        return Ok(None);
    }
    let data = value.get("data").unwrap_or(value);
    let stream_name = value["stream"].as_str();
    let event = data["e"].as_str();
    let known_session = matches!(
        event,
        Some(
            "EquityUpdate"
                | "CommodityUpdate"
                | "KR_EquityUpdate"
                | "HK_EquityUpdate"
                | "CN_EquityUpdate"
                | "TW_EquityUpdate"
                | "FXUpdate"
        )
    );
    if market == "usd_m"
        && (stream_name == Some("tradingSession") || (stream_name.is_none() && known_session))
    {
        // 交易时段是附属数据，未知类型或缺字段时只跳过本帧。
        if !known_session
            || !matches!(
                data["S"].as_str(),
                Some("PRE_MARKET" | "REGULAR" | "AFTER_MARKET" | "OVERNIGHT" | "NO_TRADING")
            )
            || data["E"].as_u64().is_none()
            || data["t"].as_u64().is_none()
            || data["T"].as_u64().is_none()
        {
            return Ok(None);
        }
        return Ok(Some(Parsed::Session {
            event: event.expect("已识别交易时段类型").into(),
            value: json!({"session":data["S"],"start":data["t"],"end":data["T"],"time":data["E"]}),
        }));
    }
    let event = event.ok_or("PROTOCOL_CHANGED: 缺少事件类型")?;
    let symbol = data["s"].as_str().ok_or("PROTOCOL_CHANGED: 行情缺少合约")?;
    // 当前合并市场协议明确带st；缺失时也不猜测市场身份。
    if event == "contractInfo" && data["st"] == 2 {
        return Ok(None);
    }
    if market == "usd_m" && data["st"] != 1 || market == "spot" && data.get("st").is_some() {
        return Err("WRONG_MARKET: USD-M行情缺少或不匹配st=1".into());
    }
    if market == "usd_m" && event == "contractInfo" {
        return Ok(Some(Parsed::ContractUpdate {
            symbol: symbol.into(),
            status: data["cs"]
                .as_str()
                .ok_or("PROTOCOL_CHANGED: 合约状态缺失")?
                .into(),
        }));
    }
    let Some(contract) = find_contract(symbol) else {
        return Err("UNKNOWN_CONTRACT: 报价不在当前目录".into());
    };
    if contract.status != "TRADING" {
        return Ok(None);
    }
    let time = data["E"]
        .as_u64()
        .filter(|t| *t > 0)
        .ok_or("PROTOCOL_CHANGED: 缺少事件时间")?;
    let (kind, stream) = match data["e"].as_str() {
        Some("aggTrade") => (PriceKind::Last, "aggTrade"),
        Some("markPriceUpdate") if market == "usd_m" => (PriceKind::Mark, "markPrice@1s"),
        Some("24hrTicker") => {
            if !desired.iter().any(|k| k.symbol == symbol) {
                return Ok(None);
            }
            alerts::parse_price(data["c"].as_str().ok_or("INVALID_PRICE: 缺少Last统计价")?)?;
            if value["stream"]
                .as_str()
                .is_some_and(|s| s != format!("{}@ticker", symbol.to_lowercase()))
            {
                return Err("WRONG_MARKET: 统计流名称不一致".into());
            }
            return Ok(Some(Parsed::Ticker {
                symbol: symbol.into(),
                value: json!({"priceKind":"last","changePercent":data["P"],"last":data["c"],"time":time}),
            }));
        }
        _ => return Err("PROTOCOL_CHANGED: 未识别的行情事件".into()),
    };
    if let Some(stream_name) = value.get("stream").and_then(Value::as_str) {
        if stream_name != format!("{}@{stream}", symbol.to_lowercase()) {
            return Err("WRONG_MARKET: 流名称与载荷不一致".into());
        }
    }
    let key = MarketKey {
        market: market.into(),
        ..MarketKey::binance(symbol, kind)
    };
    if !desired.contains(&key) {
        return Ok(None);
    }
    let price = data["p"].as_str().ok_or("INVALID_PRICE: 缺少价格")?;
    let amount = alerts::parse_price(price)?;
    Ok(Some(Parsed::Price {
        key,
        price: map_price(price, amount),
        time: if kind == PriceKind::Last {
            data["T"]
                .as_u64()
                .filter(|t| *t > 0 && *t <= time)
                .ok_or("PROTOCOL_CHANGED: 成交时间无效")?
        } else {
            time
        },
        trade_id: if kind == PriceKind::Last {
            Some(
                data["a"]
                    .as_u64()
                    .ok_or("PROTOCOL_CHANGED: 缺少聚合成交序号")?,
            )
        } else {
            None
        },
    }))
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Quote {
    pub key: MarketKey,
    pub price: String,
    pub source_utc_ms: u64,
    pub generation: u64,
    pub quality: String,
    pub direction: Option<i8>,
    #[serde(skip)]
    received: u64,
}

type IndexedQuotes = HashMap<MarketKey, (u64, Quote)>;

fn ordered_quotes<'a>(
    quotes: &'a IndexedQuotes,
    keys: Option<&HashSet<MarketKey>>,
) -> Vec<&'a Quote> {
    let mut entries: Vec<_> = match keys {
        Some(keys) => keys.iter().filter_map(|key| quotes.get(key)).collect(),
        None => quotes.values().collect(),
    };
    // 保持快照中最近写入的报价排在后面。
    entries.sort_unstable_by_key(|(sequence, _)| *sequence);
    entries.into_iter().map(|(_, quote)| quote).collect()
}

fn serialize_quotes<S>(quotes: &IndexedQuotes, serializer: S) -> Result<S::Ok, S::Error>
where
    S: serde::Serializer,
{
    ordered_quotes(quotes, None).serialize(serializer)
}

#[derive(Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Snapshot {
    pub sessions: HashMap<String, Value>,
    pub catalog: Vec<Contract>,
    #[serde(skip)]
    catalog_sample: Option<CatalogSample>,
    #[serde(skip)]
    pub(crate) catalog_revision: u64,
    #[serde(serialize_with = "serialize_quotes")]
    quotes: IndexedQuotes,
    pub tickers: HashMap<String, Value>,
    pub status: String,
    pub error: Option<String>,
    pub generation: u64,
    pub subscriptions: usize,
    pub received: u64,
    pub interruptions: u64,
    pub queue_overflows: u64,
    pub source_now: Option<u64>,
}
#[derive(Clone, Debug, PartialEq)]
pub struct Desired {
    pub network: NetworkConfig,
    pub keys: HashSet<MarketKey>,
    pub reconnect: u64,
}

struct CatalogSample {
    checked_at: Instant,
    network: NetworkConfig,
    refresh: u64,
}

impl Snapshot {
    fn record_quote(&mut self, quote: Quote, source_now: u64) {
        self.received += 1;
        self.source_now = Some(source_now);
        if let Some(entry) = self.quotes.get_mut(&quote.key) {
            *entry = (self.received, quote);
        } else {
            self.quotes
                .insert(quote.key.clone(), (self.received, quote));
        }
    }

    fn retain_quotes(&mut self, keys: &HashSet<MarketKey>) {
        self.quotes.retain(|key, _| keys.contains(key));
    }

    pub(crate) fn update_catalog(&mut self, catalog: &[Contract]) {
        if self.catalog != catalog {
            self.catalog = catalog.to_vec();
            self.catalog_revision += 1;
        }
    }

    fn reusable_catalog(&self, config: &Desired, now: Instant) -> Option<Vec<Contract>> {
        let sample = self.catalog_sample.as_ref()?;
        (sample.network == config.network
            && sample.refresh == config.reconnect
            && now.saturating_duration_since(sample.checked_at) < CATALOG_MAX_AGE)
            .then(|| self.catalog.clone())
    }
}

pub struct Feed {
    pub market: &'static str,
    alerts_only: bool,
    queue: Option<mpsc::WeakSender<Input>>,
    pub processing: Mutex<()>,
    pub desired: watch::Sender<Desired>,
    pub state: Arc<Mutex<Snapshot>>,
    pub generation: Arc<AtomicU64>,
    pub cancel: CancellationToken,
    pub origin: Instant,
    source_clock: Mutex<Option<(u64, Instant)>>,
    pub candles: crate::market_history::ChartStreams,
}
pub struct Input {
    pub observation: Observation,
    pub context: Context,
    pub trade_id: Option<u64>,
    pub skipped_stale: Option<u64>,
}
pub(crate) type AlertInputs = (mpsc::Sender<Input>, mpsc::Receiver<Input>);

// 仅由带独立目录标记的验收进程调用，经正式解析器和有界警报流提交。
pub(crate) async fn isolation_fixture(
    feed: &Feed,
    tx: mpsc::Sender<Input>,
    start: u64,
) -> AppResult<()> {
    let key = MarketKey::binance("BTCUSDT", PriceKind::Mark);
    for (index, price) in ["99", "101", "99"].into_iter().enumerate() {
        if index > 0 {
            tokio::time::sleep(Duration::from_millis(80)).await;
        }
        isolation_quote(
            feed,
            &tx,
            &key,
            price,
            start + index as u64 * 80,
            index as u64 + 1,
            None,
        )
        .await?;
    }
    Ok(())
}

#[allow(clippy::too_many_arguments)]
pub(crate) async fn isolation_quote(
    feed: &Feed,
    tx: &mpsc::Sender<Input>,
    key: &MarketKey,
    price: &str,
    time: u64,
    ordinal: u64,
    id: Option<u64>,
) -> AppResult<()> {
    let catalog = vec![Contract {
        symbol: key.symbol.clone(),
        base_asset: "BTC".into(),
        quote_asset: "USDT".into(),
        market: key.market.clone(),
        contract_type: "PERPETUAL".into(),
        status: "TRADING".into(),
        tick_size: "0.01".into(),
    }];
    let keys = HashSet::from([key.clone()]);
    let generation = feed.generation.load(Ordering::SeqCst);
    *feed.source_clock.lock().map_err(err)? = Some((now_ms().max(time), Instant::now()));
    let symbol = key.symbol.to_ascii_lowercase();
    let mut frame = match id {
        Some(id) => json!({"stream":format!("{symbol}@aggTrade"),
            "data":{"e":"aggTrade","s":key.symbol,"p":price,"E":time,"T":time,"a":id,"st":1}}),
        None => json!({"stream":format!("{symbol}@markPrice@1s"),
            "data":{"e":"markPriceUpdate","s":key.symbol,"p":price,"E":time,"st":1}}),
    };
    if feed.market == "spot" {
        frame["data"].as_object_mut().unwrap().remove("st");
    }
    let Some(Parsed::Price {
        key,
        price: (price, _),
        time,
        trade_id,
    }) = parse_market_frame(&frame, &catalog, &keys, feed.market)?
    else {
        return Err("正式行情解析器没有接收测试报价".into());
    };
    let received_mono_ms = feed.origin.elapsed().as_millis() as u64;
    tx.send(Input {
        trade_id,
        skipped_stale: None,
        observation: Observation {
            key,
            price,
            source_utc_ms: time,
            received_mono_ms,
            generation,
            ordinal,
            recovered: ordinal == 1,
            valid: true,
        },
        context: Context {
            clock: Clock {
                utc_ms: now_ms(),
                mono_ms: received_mono_ms,
            },
            generation,
            source_now_utc_ms: time,
        },
    })
    .await
    .map_err(err)
}

impl Feed {
    pub fn new(
        network: NetworkConfig,
    ) -> (
        Arc<Self>,
        watch::Receiver<Desired>,
        mpsc::Sender<Input>,
        mpsc::Receiver<Input>,
    ) {
        Self::for_market(network, "usd_m")
    }
    pub fn for_market(
        network: NetworkConfig,
        market: &'static str,
    ) -> (
        Arc<Self>,
        watch::Receiver<Desired>,
        mpsc::Sender<Input>,
        mpsc::Receiver<Input>,
    ) {
        Self::for_role(network, market, false)
    }
    pub(crate) fn for_alerts(
        network: NetworkConfig,
        market: &'static str,
    ) -> (
        Arc<Self>,
        watch::Receiver<Desired>,
        mpsc::Sender<Input>,
        mpsc::Receiver<Input>,
    ) {
        Self::for_role(network, market, true)
    }
    pub(crate) fn for_display(
        network: NetworkConfig,
        market: &'static str,
    ) -> (Arc<Self>, watch::Receiver<Desired>) {
        Self::open(network, market, false, None)
    }
    fn for_role(
        network: NetworkConfig,
        market: &'static str,
        alerts_only: bool,
    ) -> (
        Arc<Self>,
        watch::Receiver<Desired>,
        mpsc::Sender<Input>,
        mpsc::Receiver<Input>,
    ) {
        let (tx, inputs) = mpsc::channel(2048);
        let (feed, rx) = Self::open(network, market, alerts_only, Some(tx.downgrade()));
        (feed, rx, tx, inputs)
    }

    fn open(
        network: NetworkConfig,
        market: &'static str,
        alerts_only: bool,
        queue: Option<mpsc::WeakSender<Input>>,
    ) -> (Arc<Self>, watch::Receiver<Desired>) {
        let (desired, rx) = watch::channel(Desired {
            network,
            keys: HashSet::new(),
            reconnect: 0,
        });
        (
            Arc::new(Self {
                market,
                alerts_only,
                queue,
                processing: Mutex::new(()),
                desired,
                state: Default::default(),
                generation: Arc::new(AtomicU64::new(0)),
                cancel: CancellationToken::new(),
                origin: Instant::now(),
                source_clock: Mutex::new(None),
                candles: Default::default(),
            }),
            rx,
        )
    }
    pub fn snapshot(&self) -> AppResult<Value> {
        self.snapshot_inner(None)
    }
    pub(crate) fn health(&self) -> AppResult<Value> {
        let state = self.state.lock().map_err(err)?;
        Ok(json!({
            "status":state.status,"error":state.error,"generation":state.generation,
            "subscriptions":state.subscriptions,"received":state.received,
            "interruptions":state.interruptions,"queueOverflows":state.queue_overflows,
        }))
    }
    pub fn snapshot_for(&self, keys: &HashSet<MarketKey>) -> AppResult<Value> {
        self.snapshot_inner(Some(keys))
    }
    fn snapshot_inner(&self, keys: Option<&HashSet<MarketKey>>) -> AppResult<Value> {
        let state = self.state.lock().map_err(err)?;
        let quotes = ordered_quotes(&state.quotes, keys);
        let mut v = if let Some(keys) = keys {
            let tickers = state
                .tickers
                .iter()
                .filter(|(symbol, _)| {
                    keys.iter().any(|key| {
                        key.market == self.market && key.symbol.as_str() == symbol.as_str()
                    })
                })
                .collect::<HashMap<_, _>>();
            json!({"sessions":state.sessions,"quotes":quotes,"tickers":tickers,"status":state.status,"error":state.error,"generation":state.generation,"subscriptions":state.subscriptions,"received":state.received,"interruptions":state.interruptions,"queueOverflows":state.queue_overflows})
        } else {
            serde_json::to_value(&*state).map_err(err)?
        };
        let mono = self.origin.elapsed().as_millis() as u64;
        let source_now = self.source_now();
        for (row, q) in v["quotes"].as_array_mut().unwrap().iter_mut().zip(quotes) {
            let age = mono
                .saturating_sub(q.received)
                .max(source_now.map_or(0, |now| now.saturating_sub(q.source_utc_ms)));
            row["quality"] = json!(if state.status != "connected"
                || q.generation != state.generation
                || source_now.is_none_or(|now| q.source_utc_ms > now.saturating_add(5_000))
            {
                "unavailable"
            } else if age > 10_000 {
                "stale"
            } else {
                &q.quality
            });
            row["ageMs"] = json!(age);
        }
        v["sourceNow"] = json!(source_now);
        v["queueDepth"] = json!(self
            .queue
            .as_ref()
            .and_then(mpsc::WeakSender::upgrade)
            .map(|s| s.max_capacity() - s.capacity())
            .unwrap_or(0));
        Ok(v)
    }
    pub fn fresh_mark_count(&self) -> AppResult<usize> {
        let s = self.state.lock().map_err(err)?;
        let mono = self.origin.elapsed().as_millis() as u64;
        if s.status != "connected" {
            return Ok(0);
        }
        Ok(s.quotes
            .values()
            .filter(|(_, q)| {
                q.key.price_kind == PriceKind::Mark
                    && q.generation == s.generation
                    && mono.saturating_sub(q.received) <= 10000
            })
            .count())
    }
    pub fn source_now(&self) -> Option<u64> {
        self.source_now_at(Instant::now())
    }
    fn source_now_at(&self, now: Instant) -> Option<u64> {
        self.source_clock
            .lock()
            .ok()?
            .as_ref()
            .and_then(|(utc, at)| {
                let elapsed = now.checked_duration_since(*at)?;
                (elapsed < Duration::from_secs(900))
                    .then(|| utc.saturating_add(elapsed.as_millis() as u64))
            })
    }
    fn status(&self, status: &str, error: Option<String>) {
        if let Ok(mut s) = self.state.lock() {
            s.status = status.into();
            s.error = error;
        }
    }
    fn invalidate(&self) {
        let _guard = self.processing.lock().unwrap_or_else(|e| e.into_inner());
        let g = self.generation.fetch_add(1, Ordering::SeqCst) + 1;
        if let Ok(mut s) = self.state.lock() {
            s.generation = g;
            s.interruptions += 1;
            s.status = "reconnecting".into();
        }
    }
    pub fn reconnect(&self) {
        self.invalidate();
        self.desired.send_modify(|d| d.reconnect += 1);
    }

    fn connection_streams(&self, keys: &HashSet<MarketKey>) -> AppResult<BTreeSet<String>> {
        let mut set = streams_for(keys, !self.alerts_only);
        if self.market == "spot" {
            set.remove("!contractInfo");
            set.remove("tradingSession");
        }
        let chart_slots = STREAM_LIMIT
            .checked_sub(set.len())
            .ok_or_else(|| format!("LIMIT: 行情订阅超过{STREAM_LIMIT}条"))?;
        // 图表只用报价流剩余的容量，租约在有空位时会重新进入订阅集合。
        set.extend(self.candles.streams(keys).into_iter().take(chart_slots));
        Ok(set)
    }
}
pub fn streams(keys: &HashSet<MarketKey>) -> BTreeSet<String> {
    streams_for(keys, true)
}

fn streams_for(keys: &HashSet<MarketKey>, display_tickers: bool) -> BTreeSet<String> {
    let mut result = BTreeSet::new();
    for k in keys {
        result.insert(format!(
            "{}@{}",
            k.symbol.to_lowercase(),
            if k.price_kind == PriceKind::Last {
                "aggTrade"
            } else {
                "markPrice@1s"
            }
        ));
        if display_tickers {
            result.insert(format!("{}@ticker", k.symbol.to_lowercase()));
        }
    }
    if !keys.is_empty() {
        result.insert("!contractInfo".into());
        result.insert("tradingSession".into());
    }
    result
}

#[derive(Clone)]
struct Endpoints {
    time: String,
    catalog: String,
    ws: String,
}
impl Default for Endpoints {
    fn default() -> Self {
        Self {
            time: "https://fapi.binance.com/fapi/v1/time".into(),
            catalog: "https://fapi.binance.com/fapi/v1/exchangeInfo".into(),
            ws: "wss://fstream.binance.com/market/stream".into(),
        }
    }
}

#[derive(Default)]
struct RetryBackoff {
    failures: usize,
    route_missing: bool,
}

impl RetryBackoff {
    fn next_delay(&mut self) -> Duration {
        let seconds = [1, 2, 4, 8, 16, 30][self.failures.min(5)];
        self.failures = self.failures.saturating_add(1);
        Duration::from_millis(seconds * 1000 + now_ms() % 251)
    }

    async fn wait_for_route_recovery(&mut self, read_route: impl Fn() -> Option<bool>) {
        let mut checks = tokio::time::interval(Duration::from_secs(1));
        checks.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        loop {
            checks.tick().await;
            if let Some(available) = read_route() {
                let was_missing = std::mem::replace(&mut self.route_missing, !available);
                if was_missing && available {
                    self.failures = 0;
                    return;
                }
            }
        }
    }
}

fn log_market_phase(
    store: Option<&crate::store::Store>,
    feed: &Feed,
    event: &str,
    mut fields: Value,
) {
    if let Some(store) = store {
        fields["market"] = json!(feed.market);
        fields["consumer"] = json!(if feed.alerts_only {
            "alerts"
        } else {
            "display"
        });
        fields["event"] = json!(event);
        fields["generation"] = json!(feed.generation.load(Ordering::SeqCst));
        let _ = store.log("market", &fields.to_string());
    }
}

pub async fn run(feed: Arc<Feed>, desired: watch::Receiver<Desired>, tx: mpsc::Sender<Input>) {
    run_shared(feed, desired, Some(tx), None).await;
}

pub(crate) async fn run_shared(
    feed: Arc<Feed>,
    desired: watch::Receiver<Desired>,
    tx: Option<mpsc::Sender<Input>>,
    store: Option<Arc<crate::store::Store>>,
) {
    let endpoints = if feed.market == "spot" {
        Endpoints {
            time: "https://data-api.binance.vision/api/v3/time".into(),
            catalog: "https://data-api.binance.vision/api/v3/exchangeInfo".into(),
            ws: "wss://data-stream.binance.vision/stream".into(),
        }
    } else {
        Endpoints::default()
    };
    run_endpoints(feed, desired, tx, endpoints, store).await;
}
async fn run_endpoints(
    feed: Arc<Feed>,
    mut desired: watch::Receiver<Desired>,
    tx: Option<mpsc::Sender<Input>>,
    endpoints: Endpoints,
    store: Option<Arc<crate::store::Store>>,
) {
    let mut retry = RetryBackoff::default();
    loop {
        if feed.cancel.is_cancelled() {
            break;
        }
        let config = desired.borrow_and_update().clone();
        let result = tokio::select! {
            biased;
            _=feed.cancel.cancelled()=>Err("CANCELLED".into()),
            result=connection(&feed, &mut desired, &config, tx.as_ref(), &endpoints, store.as_deref(), &mut retry)=>result,
        };
        feed.invalidate();
        if feed.cancel.is_cancelled() {
            break;
        }
        match result {
            Ok(()) => {
                retry = RetryBackoff::default();
                continue;
            }
            Err(e) => feed.status("reconnecting", Some(e)),
        }
        let delay = retry.next_delay();
        let waiting = Instant::now();
        log_market_phase(
            store.as_deref(),
            &feed,
            "retry-wait-start",
            json!({"plannedMs":delay.as_millis()}),
        );
        let wake = tokio::select! {
            biased;
            _=feed.cancel.cancelled()=>break,
            _=desired.changed()=>{retry = RetryBackoff::default(); "subscription-changed"},
            _=retry.wait_for_route_recovery(network::has_default_route), if cfg!(windows)=>{
                log_market_phase(store.as_deref(), &feed, "route-restored", json!({}));
                "route-restored"
            },
            _=tokio::time::sleep(delay)=>"timer"
        };
        log_market_phase(
            store.as_deref(),
            &feed,
            "retry-wait-end",
            json!({"waitMs":waiting.elapsed().as_millis(),"wake":wake}),
        );
    }
    feed.status("stopped", None);
}

async fn connection(
    feed: &Feed,
    desired: &mut watch::Receiver<Desired>,
    config: &Desired,
    tx: Option<&mpsc::Sender<Input>>,
    endpoints: &Endpoints,
    store: Option<&crate::store::Store>,
    retry: &mut RetryBackoff,
) -> AppResult<()> {
    use crate::market_rest::{self, Budget};
    feed.status("connecting", None);
    let cancel = feed.cancel.child_token();
    let connecting_at = Instant::now();
    let bootstrap = async {
        let start = Instant::now();
        let budget = Budget::for_market(feed.market);
        let time = market_rest::bootstrap(store, &config.network, budget, &endpoints.time, &cancel)
            .await?;
        let server: Value = serde_json::from_str(&time).map_err(err)?;
        let source = server["serverTime"]
            .as_u64()
            .ok_or("PROTOCOL_CHANGED: 无服务器时间")?;
        let latency = start.elapsed().as_millis() as u64;
        if latency > 5000 {
            return Err("CLOCK_UNCERTAIN: 时间请求往返超过5秒".into());
        }
        let anchor = Instant::now();
        let source = source + latency / 2;
        let cached = feed
            .state
            .lock()
            .map_err(err)?
            .reusable_catalog(config, Instant::now());
        let catalog = match cached {
            Some(catalog) => catalog,
            None => {
                let text = market_rest::bootstrap(
                    store,
                    &config.network,
                    budget,
                    &endpoints.catalog,
                    &cancel,
                )
                .await?;
                let catalog = parse_market_catalog(&text, feed.market)?;
                let mut state = feed.state.lock().map_err(err)?;
                state.update_catalog(&catalog);
                state.catalog_sample = Some(CatalogSample {
                    checked_at: Instant::now(),
                    network: config.network.clone(),
                    refresh: config.reconnect,
                });
                catalog
            }
        };
        Ok::<_, String>((source, anchor, catalog))
    };
    let watching_route = retry.route_missing;
    let (source, anchor, catalog) = tokio::select! {
        biased;
        _=feed.cancel.cancelled()=>return Err("CANCELLED".into()),
        _=desired.changed()=>return Ok(()),
        _=retry.wait_for_route_recovery(network::has_default_route), if watching_route=>{
            log_market_phase(store, feed, "route-restored", json!({}));
            return Ok(());
        },
        r=bootstrap=>r?,
    };
    *feed.source_clock.lock().map_err(err)? = Some((source, anchor));
    if config.keys.is_empty() {
        {
            let mut state = feed.state.lock().map_err(err)?;
            state.quotes.clear();
            state.status = "idle".into();
            state.error = None;
        }
        tokio::select! {_=feed.cancel.cancelled()=>{},_=desired.changed()=>{},_=tokio::time::sleep(Duration::from_secs(600))=>{}}
        return Ok(());
    }
    let supported = |keys: &HashSet<MarketKey>| {
        keys.iter()
            .filter(|k| {
                find_sorted_contract(&catalog, &k.symbol).is_some_and(|c| c.status == "TRADING")
            })
            .cloned()
            .collect::<HashSet<_>>()
    };
    let mut keys = supported(&config.keys);
    let mut active = feed.connection_streams(&keys)?;
    if active.is_empty() {
        return Err("DATA_UNAVAILABLE: 所需合约均不在可交易目录".into());
    }
    let url = format!(
        "{}?streams={}",
        endpoints.ws,
        active.iter().cloned().collect::<Vec<_>>().join("/")
    );
    let url = url::Url::parse(&url).map_err(err)?.to_string();
    let handshaking_at = Instant::now();
    log_market_phase(
        store,
        feed,
        "websocket-handshake-start",
        json!({"bootstrapMs":connecting_at.elapsed().as_millis()}),
    );
    let socket = tokio::select! {
        biased;
        _=desired.changed()=>return Ok(()),
        _=retry.wait_for_route_recovery(network::has_default_route), if watching_route=>{
            log_market_phase(store, feed, "route-restored", json!({}));
            return Ok(());
        },
        r=network::connect_ws(&config.network,&url,&cancel)=>r,
    };
    let connected_at = Instant::now();
    let handshake_ms = connected_at.duration_since(handshaking_at).as_millis();
    if socket.is_err() {
        log_market_phase(
            store,
            feed,
            "websocket-handshake-failed",
            json!({"handshakeMs":handshake_ms}),
        );
    }
    let mut ws = socket?;
    let generation = {
        let _guard = feed.processing.lock().map_err(err)?;
        feed.generation.fetch_add(1, Ordering::SeqCst) + 1
    };
    {
        let mut s = feed.state.lock().map_err(err)?;
        s.retain_quotes(&keys);
        s.generation = generation;
        s.subscriptions = active.len();
        s.status = "connected".into();
        s.error = None;
    }
    log_market_phase(
        store,
        feed,
        "websocket-connected",
        json!({"handshakeMs":handshake_ms}),
    );
    let mut ordinal = 0;
    struct LastQuote {
        time: u64,
        raw_price: String,
        amount: alerts::Price,
        trade_id: Option<u64>,
        received: u64,
    }
    let mut last = HashMap::<MarketKey, LastQuote>::new();
    let mut skipped_stale = HashMap::<MarketKey, u64>::new();
    let mut last_frame = Instant::now();
    let mut heartbeat = tokio::time::interval(Duration::from_secs(20));
    heartbeat.tick().await;
    let mut controls = tokio::time::interval(Duration::from_secs(1));
    controls.tick().await;
    let mut ack: Option<(String, Instant)> = None;
    let mut request = 0u64;
    loop {
        tokio::select! {biased;
            _=feed.cancel.cancelled()=>return Err("CANCELLED".into()),
            changed=desired.changed()=>{
                changed.map_err(err)?;
                let next=desired.borrow_and_update().clone();
                if next.network!=config.network||next.reconnect!=config.reconnect{return Ok(());}
                let next_keys=supported(&next.keys);
                if keys!=next_keys {
                    feed.state.lock().map_err(err)?.retain_quotes(&next_keys);
                    keys=next_keys;
                    skipped_stale.retain(|key,_|keys.contains(key));
                }
                if next.keys.is_empty(){return Ok(());}
            },
            _=controls.tick()=>{
                let target=feed.connection_streams(&keys)?;
                if ack.as_ref().is_some_and(|(_,at)|at.elapsed()>Duration::from_secs(10)){return Err("SUBSCRIBE_TIMEOUT: 订阅确认超时".into());}
                if ack.is_none()&&target!=active {let removed=active.difference(&target).cloned().collect::<Vec<_>>();let added=target.difference(&active).cloned().collect::<Vec<_>>();let(method,params)=if !removed.is_empty(){("UNSUBSCRIBE",removed)}else{("SUBSCRIBE",added)};request+=1;let id=format!("g{generation:x}r{request:x}");ws.send(Message::Text(json!({"method":method,"params":params,"id":id}).to_string().into())).await.map_err(err)?;ack=Some((id,Instant::now()));if method=="UNSUBSCRIBE"{for p in params{active.remove(&p);}}else{active.extend(params);}feed.state.lock().map_err(err)?.subscriptions=active.len();}
            },
            _=heartbeat.tick()=>{
                if last_frame.elapsed()>Duration::from_secs(60){return Err("HEARTBEAT_TIMEOUT: 60秒未收到任何数据或心跳".into());}
                // 定期校正源时钟并轮换连接，寿命远短于官方24小时上限。
                if anchor.elapsed()>CATALOG_MAX_AGE {
                    feed.state.lock().map_err(err)?.catalog_sample = None;
                    return Ok(());
                }
                ws.send(Message::Ping(Vec::new().into())).await.map_err(err)?;
            },
            frame=ws.next()=>{let frame=frame.ok_or("DISCONNECTED: 行情连接结束")?.map_err(err)?;last_frame=Instant::now();match frame {
                Message::Ping(_)=>{ws.flush().await.map_err(err)?;},Message::Close(_)=>return Err("DISCONNECTED: 服务端关闭连接".into()),
                Message::Text(text)=>{
                    let v:Value=serde_json::from_str(&text).map_err(err)?;
                    if let Some(id)=v["id"].as_str(){if v.get("code").is_some(){return Err("SUBSCRIBE_FAILED: 交易所拒绝订阅".into());}if ack.as_ref().is_some_and(|(pending,_)|pending==id){ack=None;}continue;}
                    let mono=feed.origin.elapsed().as_millis() as u64;let source_now=source+anchor.elapsed().as_millis() as u64;
                    if v["data"]["e"] == "kline" {
                        feed.candles.record(&v, generation, source_now);
                        continue;
                    }
                    match parse_market_frame(&v,&catalog,&keys,feed.market)? {
                        Some(Parsed::Session{event,mut value})=>{value["generation"]=json!(generation);feed.state.lock().map_err(err)?.sessions.insert(event,value);},
                        Some(Parsed::ContractUpdate{symbol,status})=>{
                            if find_sorted_contract(&catalog,&symbol).is_none_or(|c|c.status!=status) {
                                feed.state.lock().map_err(err)?.catalog_sample = None;
                                return Ok(());
                            }
                        },
                        Some(Parsed::Ticker{symbol,value}) if !feed.alerts_only=>{feed.state.lock().map_err(err)?.tickers.insert(symbol,value);},
                        Some(Parsed::Price{key,price:(price,amount),time,trade_id})=>{
                            let previous=last.get(&key);
                            if previous.is_some_and(|p|time<p.time||(time==p.time&&price==p.raw_price&&trade_id.is_none())||trade_id.zip(p.trade_id).is_some_and(|(a,b)|a<=b)){continue;}
                            if time>source_now.saturating_add(5000) {continue;}
                            if source_now.saturating_sub(time)>10000 {
                                if feed.alerts_only {
                                    let pending=skipped_stale.entry(key).or_insert(time);
                                    *pending=(*pending).min(time);
                                }
                                continue;
                            }
                            let recent=previous.filter(|p|mono.saturating_sub(p.received)<=10_000);
                            let recovered=recent.is_none();
                            let direction=recent.map(|p|amount.cmp(&p.amount) as i8);
                            last.insert(key.clone(),LastQuote{time,raw_price:price.clone(),amount,trade_id,received:mono});ordinal+=1;
                            if let Some(tx)=tx {
                                let input=Input{trade_id,skipped_stale:skipped_stale.remove(&key),observation:Observation{key:key.clone(),price:price.clone(),source_utc_ms:time,received_mono_ms:mono,generation,ordinal,recovered,valid:true},context:Context{clock:Clock{utc_ms:now_ms(),mono_ms:mono},generation,source_now_utc_ms:source_now}};
                                if tx.try_send(input).is_err(){feed.state.lock().map_err(err)?.queue_overflows+=1;return Err("QUEUE_OVERFLOW: 警报输入队列已满，停止该代次并恢复".into());}
                            }
                            if ordinal==1 {
                                *retry=RetryBackoff::default();
                                log_market_phase(store, feed, "first-usable-quote", json!({"firstQuoteMs":connected_at.elapsed().as_millis()}));
                            }
                            feed.state.lock().map_err(err)?.record_quote(
                                Quote{key,price,source_utc_ms:time,generation,quality:"fresh".into(),direction,received:mono},
                                source_now,
                            );
                        },Some(Parsed::Ticker{..})|None=>{}
                    }
                },_=>{}
            }}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[tokio::test]
    async fn restored_route_interrupts_capped_backoff_only_once() {
        let mut retry = RetryBackoff::default();
        for seconds in [1, 2, 4, 8, 16, 30, 30] {
            assert_eq!(retry.next_delay().as_secs(), seconds);
        }
        let checks = std::cell::Cell::new(0);
        tokio::time::timeout(
            Duration::from_secs(4),
            retry.wait_for_route_recovery(|| {
                let checked = checks.get();
                checks.set(checked + 1);
                match checked {
                    0 => Some(false),
                    1 => None,
                    _ => Some(true),
                }
            }),
        )
        .await
        .expect("默认路由恢复应提前结束 30 秒退避");
        assert_eq!(retry.next_delay().as_secs(), 1);
        assert!(
            tokio::time::timeout(
                Duration::from_millis(60),
                retry.wait_for_route_recovery(|| Some(true)),
            )
            .await
            .is_err(),
            "路由持续在线时，交易所异常仍应按退避节奏重试"
        );
        assert_eq!(retry.next_delay().as_secs(), 2);
    }

    #[test]
    fn spot_catalog_and_trade_keep_market_identity_and_do_not_admit_mark_prices() {
        let data = json!({"symbols":[{"symbol":"BTCUSDT","baseAsset":"BTC","quoteAsset":"USDT","status":"TRADING","isSpotTradingAllowed":true,"filters":[{"filterType":"PRICE_FILTER","tickSize":"0.01"}]}]});
        let catalog = parse_market_catalog(&data.to_string(), "spot").unwrap();
        let key = MarketKey::spot("BTCUSDT");
        assert!(MarketKey {
            price_kind: PriceKind::Mark,
            ..key.clone()
        }
        .validate()
        .is_err());
        let desired = HashSet::from([key.clone()]);
        let frame = json!({"stream":"btcusdt@aggTrade","data":{"e":"aggTrade","E":1100,"T":1090,"s":"BTCUSDT","a":7,"p":"20.1"}});
        assert!(
            matches!(parse_market_frame(&frame,&catalog,&desired,"spot").unwrap(),Some(Parsed::Price {key:observed,time:1090,trade_id:Some(7),..}) if observed==key)
        );
        assert!(parse_frame(&frame.to_string(), &catalog, &desired).is_err());
        let mut wrong = frame.clone();
        wrong["data"]["st"] = json!(1);
        assert!(parse_market_frame(&wrong, &catalog, &desired, "spot").is_err());
        let mut wrong = frame;
        wrong["stream"] = json!("ethusdt@aggTrade");
        assert!(parse_market_frame(&wrong, &catalog, &desired, "spot").is_err());
    }
    #[tokio::test]
    async fn queue_depth_tracks_enqueued_and_consumed_observations_without_keeping_sender_alive() {
        let (feed, _, tx, mut rx) = Feed::new(NetworkConfig::Direct);
        let quote = Observation {
            key: MarketKey::binance("BTCUSDT", PriceKind::Mark),
            price: "100".into(),
            source_utc_ms: 1,
            received_mono_ms: 1,
            generation: 1,
            ordinal: 1,
            recovered: false,
            valid: true,
        };
        tx.try_send(Input {
            trade_id: None,
            skipped_stale: None,
            observation: quote,
            context: Context {
                clock: Clock {
                    utc_ms: 1,
                    mono_ms: 1,
                },
                generation: 1,
                source_now_utc_ms: 1,
            },
        })
        .unwrap();
        assert_eq!(feed.snapshot().unwrap()["queueDepth"], 1);
        rx.recv().await.unwrap();
        assert_eq!(feed.snapshot().unwrap()["queueDepth"], 0);
        drop(tx);
        assert!(tokio::time::timeout(Duration::from_millis(100), rx.recv())
            .await
            .unwrap()
            .is_none());
    }

    #[test]
    fn candle_leases_yield_to_a_full_quote_connection_and_resume_with_free_slots() {
        use crate::market_history::{History, LiveRequest};

        let (feed, _, _, _) = Feed::new(NetworkConfig::Direct);
        let key_for = |n| MarketKey::binance(&format!("CAP{n:03}USDT"), PriceKind::Last);
        let mut keys: HashSet<_> = (0..449).map(key_for).collect();
        let quotes = streams(&keys);
        assert_eq!(quotes.len(), STREAM_LIMIT);
        let history = History::default();
        history
            .live(
                &std::env::temp_dir(),
                &feed.candles,
                "window",
                LiveRequest {
                    key: key_for(1),
                    interval: "5m".into(),
                    release: false,
                },
                1,
                true,
            )
            .unwrap();
        assert_eq!(feed.connection_streams(&keys).unwrap(), quotes);

        assert!(keys.remove(&key_for(0)));
        let mut quotes_with_candle = streams(&keys);
        quotes_with_candle.insert("cap001usdt@kline_5m".into());
        assert_eq!(feed.connection_streams(&keys).unwrap(), quotes_with_candle);

        keys.insert(key_for(0));
        assert_eq!(feed.connection_streams(&keys).unwrap(), quotes);
    }

    #[test]
    fn alert_connections_omit_only_the_display_tickers() {
        for market in ["spot", "usd_m"] {
            let keys = if market == "spot" {
                HashSet::from([MarketKey::spot("BTCUSDT")])
            } else {
                HashSet::from([
                    MarketKey::binance("BTCUSDT", PriceKind::Last),
                    MarketKey::binance("BTCUSDT", PriceKind::Mark),
                ])
            };
            let (display, _, _, _) = Feed::for_market(NetworkConfig::Direct, market);
            let (alerts, _, _, _) = Feed::for_alerts(NetworkConfig::Direct, market);
            let mut expected = display.connection_streams(&keys).unwrap();
            assert!(expected.remove("btcusdt@ticker"));
            assert_eq!(alerts.connection_streams(&keys).unwrap(), expected);
            assert!(expected.contains("btcusdt@aggTrade"));
        }
    }

    async fn local_endpoints(
        burst: bool,
        stale_prefix: bool,
    ) -> (Endpoints, Vec<tokio::task::JoinHandle<()>>, Arc<AtomicU64>) {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let http = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = http.local_addr().unwrap().port();
        let catalog_requests = Arc::new(AtomicU64::new(0));
        let counted = catalog_requests.clone();
        let http_task = tokio::spawn(async move {
            loop {
                let (mut stream, _) = http.accept().await.unwrap();
                let counted = counted.clone();
                tokio::spawn(async move {
                    let mut buf = [0; 2048];
                    let n = stream.read(&mut buf).await.unwrap();
                    let request = String::from_utf8_lossy(&buf[..n]);
                    let rows=["BTCUSDT","ETHUSDT"].into_iter().map(|s|json!({"symbol":s,"baseAsset":s,"quoteAsset":"USDT","contractType":"PERPETUAL","status":"TRADING","filters":[{"filterType":"PRICE_FILTER","tickSize":"0.1"}]})).collect::<Vec<_>>();
                    let body = if request.contains("/time") {
                        json!({"serverTime":now_ms()})
                    } else {
                        counted.fetch_add(1, Ordering::SeqCst);
                        json!({"symbols":rows})
                    }
                    .to_string();
                    stream.write_all(format!("HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",body.len()).as_bytes()).await.unwrap();
                });
            }
        });
        let ws = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let ws_port = ws.local_addr().unwrap().port();
        let ws_task = tokio::spawn(async move {
            loop {
                let (stream, _) = ws.accept().await.unwrap();
                tokio::spawn(async move {
                    let mut ws = tokio_tungstenite::accept_async(stream).await.unwrap();
                    let base = now_ms();
                    if stale_prefix {
                        let old = json!({"e":"markPriceUpdate","s":"BTCUSDT","p":"125","E":base-15_000,"st":1});
                        if ws
                            .send(Message::Text(old.to_string().into()))
                            .await
                            .is_err()
                        {
                            return;
                        }
                    }
                    for index in 0..if burst { 12 } else { 2 } {
                        if !burst && index == 1 {
                            tokio::time::sleep(Duration::from_millis(250)).await;
                            for event in ["TW_EquityUpdate", "New_EquityUpdate"] {
                                let session = json!({"stream":"tradingSession", "data":{
                                    "e":event,"E":base,"t":base,"T":base+1000,"S":"NO_TRADING"
                                }});
                                if ws
                                    .send(Message::Text(session.to_string().into()))
                                    .await
                                    .is_err()
                                {
                                    return;
                                }
                            }
                        }
                        let symbol = if !burst && index == 1 {
                            "ETHUSDT"
                        } else {
                            "BTCUSDT"
                        };
                        let v = json!({"e":"markPriceUpdate","s":symbol,"p":format!("{}",100+index),"E":base+index,"st":1});
                        if ws.send(Message::Text(v.to_string().into())).await.is_err() {
                            return;
                        }
                    }
                    while let Some(Ok(frame)) = ws.next().await {
                        match frame {
                            Message::Ping(_) => {
                                let _ = ws.flush().await;
                            }
                            Message::Text(text) => {
                                if let Ok(v) = serde_json::from_str::<Value>(&text) {
                                    let _ = ws
                                        .send(Message::Text(
                                            json!({"result":null,"id":v["id"]}).to_string().into(),
                                        ))
                                        .await;
                                }
                            }
                            _ => {}
                        }
                    }
                });
            }
        });
        (
            Endpoints {
                time: format!("http://127.0.0.1:{port}/time"),
                catalog: format!("http://127.0.0.1:{port}/catalog"),
                ws: format!("ws://127.0.0.1:{ws_port}/stream"),
            },
            vec![http_task, ws_task],
            catalog_requests,
        )
    }

    #[tokio::test]
    async fn alert_reader_marks_filtered_frames_and_logs_connection_phases() {
        let (endpoints, servers, _) = local_endpoints(false, true).await;
        let store = Arc::new(
            crate::store::Store::open(
                std::env::temp_dir()
                    .join(format!("souldesk-market-phases-{}", uuid::Uuid::new_v4())),
            )
            .unwrap(),
        );
        let (feed, desired, tx, mut inputs) = Feed::for_alerts(NetworkConfig::Direct, "usd_m");
        feed.desired.send_modify(|d| {
            d.keys
                .insert(MarketKey::binance("UNKNOWNUSDT", PriceKind::Mark));
        });
        let runner = tokio::spawn(run_endpoints(
            feed.clone(),
            desired,
            Some(tx),
            endpoints,
            Some(store.clone()),
        ));
        let path = store.root.join("logs/current.jsonl");
        tokio::time::timeout(Duration::from_secs(5), async {
            while !std::fs::read_to_string(&path).is_ok_and(|log| log.contains("retry-wait-start"))
            {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .unwrap();
        feed.desired.send_modify(|d| {
            d.keys = HashSet::from([MarketKey::binance("BTCUSDT", PriceKind::Mark)]);
        });
        let input = tokio::time::timeout(Duration::from_secs(5), inputs.recv())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(input.observation.price, "100");
        assert_eq!(
            input.skipped_stale,
            Some(input.observation.source_utc_ms - 15_000)
        );
        feed.cancel.cancel();
        runner.await.unwrap();
        for server in servers {
            server.abort();
        }
        let phases: Vec<Value> = std::fs::read_to_string(path)
            .unwrap()
            .lines()
            .filter_map(|line| {
                let line: Value = serde_json::from_str(line).unwrap();
                (line["category"] == "market")
                    .then(|| serde_json::from_str(line["message"].as_str().unwrap()).unwrap())
            })
            .collect();
        let find = |name| phases.iter().find(|phase| phase["event"] == name).unwrap();
        assert!(find("retry-wait-start")["plannedMs"].is_number());
        assert!(find("retry-wait-end")["waitMs"].is_number());
        assert!(find("websocket-handshake-start")["bootstrapMs"].is_number());
        assert!(find("websocket-connected")["handshakeMs"].is_number());
        let first = find("first-usable-quote");
        assert!(first["firstQuoteMs"].is_number());
        assert_eq!(first["market"], "usd_m");
        assert_eq!(first["consumer"], "alerts");
        assert_eq!(first["generation"], input.observation.generation);
    }

    #[tokio::test]
    async fn warm_reconnect_uses_fresh_catalog_and_explicit_refresh_fetches_again() {
        let (endpoints, servers, catalog_requests) = local_endpoints(false, false).await;
        let (feed, mut desired, tx, mut input) = Feed::new(NetworkConfig::Direct);
        let mut retry = RetryBackoff::default();
        for (refresh, requests) in [(false, 1), (false, 1), (true, 2)] {
            feed.desired.send_modify(|current| {
                current.keys = HashSet::from([MarketKey::binance("BTCUSDT", PriceKind::Mark)]);
                current.reconnect += u64::from(refresh);
            });
            let config = desired.borrow_and_update().clone();
            let (session, ()) = tokio::join!(
                connection(
                    &feed,
                    &mut desired,
                    &config,
                    Some(&tx),
                    &endpoints,
                    None,
                    &mut retry
                ),
                async {
                    let input = tokio::time::timeout(Duration::from_secs(3), input.recv())
                        .await
                        .unwrap()
                        .unwrap();
                    assert!(input.observation.recovered);
                    feed.desired.send_modify(|current| current.keys.clear());
                },
            );
            session.unwrap();
            assert_eq!(catalog_requests.load(Ordering::SeqCst), requests);
        }
        let mut config = desired.borrow().clone();
        let state = feed.state.lock().unwrap();
        let now = Instant::now();
        assert!(state.reusable_catalog(&config, now).is_some());
        assert!(state
            .reusable_catalog(&config, now + CATALOG_MAX_AGE)
            .is_none());
        config.network = NetworkConfig::Http {
            host: "localhost".into(),
            port: 8181,
        };
        assert!(state.reusable_catalog(&config, now).is_none());
        for task in servers {
            task.abort();
        }
    }

    #[tokio::test]
    async fn fresh_market_data_resets_failures_before_the_next_disconnection() {
        let (endpoints, servers, _) = local_endpoints(false, false).await;
        let (feed, mut desired, tx, mut input) = Feed::new(NetworkConfig::Direct);
        feed.desired.send_modify(|current| {
            current.keys = HashSet::from([MarketKey::binance("BTCUSDT", PriceKind::Mark)]);
        });
        let config = desired.borrow_and_update().clone();
        let mut retry = RetryBackoff {
            failures: 6,
            route_missing: false,
        };
        let (session, ()) = tokio::join!(
            connection(
                &feed,
                &mut desired,
                &config,
                Some(&tx),
                &endpoints,
                None,
                &mut retry
            ),
            async {
                let received = tokio::time::timeout(Duration::from_secs(3), input.recv())
                    .await
                    .unwrap()
                    .unwrap();
                assert!(received.observation.recovered);
                feed.cancel.cancel();
            },
        );
        assert!(session.is_err());
        assert_eq!(retry.next_delay().as_secs(), 1);
        for task in servers {
            task.abort();
        }
    }

    #[tokio::test]
    async fn reconnect_recovers_each_stream_independently_and_cancels_the_live_reader() {
        let (endpoints, servers, _) = local_endpoints(false, false).await;
        let (feed, rx, tx, mut input) = Feed::new(NetworkConfig::Direct);
        feed.desired.send_modify(|d| {
            d.keys = HashSet::from([
                MarketKey::binance("BTCUSDT", PriceKind::Mark),
                MarketKey::binance("ETHUSDT", PriceKind::Mark),
            ])
        });
        let run = tokio::spawn(run_endpoints(feed.clone(), rx, Some(tx), endpoints, None));
        let first = tokio::time::timeout(Duration::from_secs(3), input.recv())
            .await
            .unwrap()
            .unwrap();
        assert!(first.observation.recovered);
        let second = tokio::time::timeout(Duration::from_secs(3), input.recv())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(second.observation.key.symbol, "ETHUSDT");
        assert!(second.observation.recovered);
        assert_eq!(second.observation.generation, first.observation.generation);
        let snapshot = feed.snapshot().unwrap();
        assert_eq!(
            snapshot["sessions"]["TW_EquityUpdate"]["session"],
            "NO_TRADING"
        );
        assert!(snapshot["sessions"]["New_EquityUpdate"].is_null());
        feed.desired.send_modify(|d| d.reconnect += 1);
        let third = tokio::time::timeout(Duration::from_secs(3), input.recv())
            .await
            .unwrap()
            .unwrap();
        assert!(third.observation.generation > first.observation.generation);
        assert!(third.observation.recovered);
        let snapshot = feed.snapshot().unwrap();
        assert!(snapshot["quotes"]
            .as_array()
            .unwrap()
            .iter()
            .any(|q| q["key"]["symbol"] == "ETHUSDT" && q["quality"] == "unavailable"));
        let fourth = tokio::time::timeout(Duration::from_secs(3), input.recv())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(fourth.observation.key.symbol, "ETHUSDT");
        assert!(fourth.observation.recovered);
        feed.cancel.cancel();
        tokio::time::timeout(Duration::from_secs(1), run)
            .await
            .unwrap()
            .unwrap();
        for task in servers {
            task.abort();
        }
    }
    #[tokio::test]
    async fn display_feed_updates_snapshots_without_an_alert_queue() {
        let (endpoints, servers, _) = local_endpoints(true, false).await;
        let (feed, rx) = Feed::for_display(NetworkConfig::Direct, "usd_m");
        feed.desired.send_modify(|d| {
            d.keys
                .insert(MarketKey::binance("BTCUSDT", PriceKind::Mark));
        });
        let run = tokio::spawn(run_endpoints(feed.clone(), rx, None, endpoints, None));
        let snapshot = tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                let current = feed.snapshot().unwrap();
                if current["received"] == 12 {
                    break current;
                }
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .unwrap();
        assert!(feed.queue.is_none());
        assert_eq!(snapshot["generation"], 1);
        assert_eq!(snapshot["queueDepth"], 0);
        assert_eq!(snapshot["queueOverflows"], 0);
        assert_eq!(snapshot["status"], "connected");
        assert_eq!(snapshot["quotes"][0]["price"], "111");
        assert_eq!(snapshot["quotes"][0]["quality"], "fresh");
        assert_eq!(snapshot["quotes"][0]["direction"], 1);
        feed.desired.send_modify(|desired| desired.keys.clear());
        tokio::time::timeout(Duration::from_secs(2), async {
            while !feed.snapshot().unwrap()["quotes"]
                .as_array()
                .unwrap()
                .is_empty()
            {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .expect("无需等待下一笔成交就应清除已退订报价");
        feed.cancel.cancel();
        tokio::time::timeout(Duration::from_secs(1), run)
            .await
            .unwrap()
            .unwrap();
        for task in servers {
            task.abort();
        }
    }

    #[tokio::test]
    async fn queue_overflow_invalidates_generation_instead_of_silently_dropping_a_price() {
        let (endpoints, servers, _) = local_endpoints(true, false).await;
        let (feed, rx, _, _) = Feed::for_alerts(NetworkConfig::Direct, "usd_m");
        let (tx, mut pending) = mpsc::channel(4);
        feed.desired.send_modify(|d| {
            d.keys = HashSet::from([MarketKey::binance("BTCUSDT", PriceKind::Mark)])
        });
        let run = tokio::spawn(run_endpoints(feed.clone(), rx, Some(tx), endpoints, None));
        tokio::time::timeout(Duration::from_secs(3), async {
            loop {
                if feed.state.lock().unwrap().queue_overflows > 0 {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .unwrap();
        let old = pending.recv().await.unwrap();
        assert_ne!(
            old.observation.generation,
            feed.generation.load(Ordering::SeqCst)
        );
        assert_eq!(feed.snapshot().unwrap()["status"], "reconnecting");
        feed.cancel.cancel();
        tokio::time::timeout(Duration::from_secs(1), run)
            .await
            .unwrap()
            .unwrap();
        for task in servers {
            task.abort();
        }
    }
    #[test]
    fn last_price_uses_trade_time_and_session_metadata_does_not_pretend_to_be_a_quote() {
        let keys = HashSet::from([MarketKey::binance("BTCUSDT", PriceKind::Last)]);
        let trade = json!({"e":"aggTrade","s":"BTCUSDT","p":"100","E":2000,"T":1000,"a":2,"st":1});
        assert!(matches!(
            parse_frame(&trade.to_string(), &catalog(), &keys).unwrap(),
            Some(Parsed::Price { time: 1000, .. })
        ));
        let session = json!({"e":"EquityUpdate","E":2000,"t":1000,"T":3000,"S":"NO_TRADING"});
        assert!(matches!(
            parse_frame(&session.to_string(), &catalog(), &keys).unwrap(),
            Some(Parsed::Session { .. })
        ));
    }
    #[test]
    fn source_clock_expires_and_snapshot_never_exposes_an_old_generation_as_fresh() {
        let (feed, _, _, _) = Feed::new(NetworkConfig::Direct);
        assert!(feed.source_now().is_none());
        *feed.source_clock.lock().unwrap() = Some((1_700_000_000_000, Instant::now()));
        assert!(feed.source_now().unwrap() >= 1_700_000_000_000);
        // 向未来推进观测点，避免新启动的Windows虚拟机不能回拨15分钟。
        let at = Instant::now();
        *feed.source_clock.lock().unwrap() = Some((1, at));
        assert!(feed.source_now_at(at + Duration::from_secs(899)).is_some());
        assert!(feed.source_now_at(at + Duration::from_secs(900)).is_none());
        assert!(feed.source_now_at(at + Duration::from_secs(901)).is_none());
        {
            let mut s = feed.state.lock().unwrap();
            s.status = "connected".into();
            s.generation = 2;
            s.record_quote(
                Quote {
                    key: MarketKey::binance("BTCUSDT", PriceKind::Last),
                    price: "100".into(),
                    source_utc_ms: 1,
                    generation: 1,
                    quality: "fresh".into(),
                    direction: None,
                    received: 0,
                },
                1,
            );
        }
        assert_eq!(
            feed.snapshot().unwrap()["quotes"][0]["quality"],
            "unavailable"
        );
    }
    #[test]
    fn snapshot_counts_age_from_the_exchange_even_when_the_quote_arrived_recently() {
        let (feed, _, _, _) = Feed::new(NetworkConfig::Direct);
        let source_now = 1_700_000_000_000;
        *feed.source_clock.lock().unwrap() = Some((source_now, Instant::now()));
        {
            let mut state = feed.state.lock().unwrap();
            state.status = "connected".into();
            state.generation = 1;
            state.record_quote(
                Quote {
                    key: MarketKey::spot("BTCUSDT"),
                    price: "100".into(),
                    source_utc_ms: source_now - 10_001,
                    generation: 1,
                    quality: "fresh".into(),
                    direction: None,
                    received: feed.origin.elapsed().as_millis() as u64,
                },
                source_now,
            );
        }
        let quote = &feed.snapshot().unwrap()["quotes"][0];
        assert_eq!(quote["quality"], "stale");
        assert!(quote["ageMs"].as_u64().unwrap() >= 10_001);
    }

    #[test]
    fn indexed_quotes_preserve_array_order_and_full_key_when_filtering_and_removing() {
        let (feed, _, _, _) = Feed::new(NetworkConfig::Direct);
        let source_now = 1_700_000_000_000;
        *feed.source_clock.lock().unwrap() = Some((source_now, Instant::now()));
        let last = MarketKey::binance("BTCUSDT", PriceKind::Last);
        let mark = MarketKey::binance("BTCUSDT", PriceKind::Mark);
        let spot = MarketKey::spot("BTCUSDT");
        {
            let mut state = feed.state.lock().unwrap();
            state.status = "connected".into();
            state.generation = 1;
            for (key, price) in [(&last, "100"), (&mark, "99"), (&spot, "98"), (&last, "101")] {
                state.record_quote(
                    Quote {
                        key: key.clone(),
                        price: price.into(),
                        source_utc_ms: source_now,
                        generation: 1,
                        quality: "fresh".into(),
                        direction: None,
                        received: 0,
                    },
                    source_now,
                );
            }
        }
        let all = feed.snapshot().unwrap();
        assert_eq!(all["received"], 4);
        let rows = all["quotes"].as_array().unwrap();
        assert_eq!(rows.len(), 3);
        for (row, (key, price)) in rows
            .iter()
            .zip([(&mark, "99"), (&spot, "98"), (&last, "101")])
        {
            assert_eq!(row["key"], json!(key));
            assert_eq!(row["price"], price);
            assert_eq!(row["quality"], "fresh");
            assert!(row.get("sequence").is_none());
        }
        let keys = HashSet::from([last, spot]);
        let visible = feed.snapshot_for(&keys).unwrap();
        assert_eq!(visible["quotes"].as_array().unwrap().len(), 2);
        assert_eq!(visible["quotes"][0]["price"], "98");
        assert_eq!(visible["quotes"][1]["price"], "101");

        feed.state
            .lock()
            .unwrap()
            .retain_quotes(&HashSet::from([mark]));
        let after = feed.snapshot().unwrap();
        assert_eq!(after["quotes"].as_array().unwrap().len(), 1);
        assert_eq!(after["quotes"][0]["price"], "99");
        assert_eq!(after["received"], 4);
    }
    fn catalog() -> Vec<Contract> {
        vec![Contract {
            symbol: "BTCUSDT".into(),
            base_asset: "BTC".into(),
            quote_asset: "USDT".into(),
            market: "usd_m".into(),
            contract_type: "PERPETUAL".into(),
            status: "TRADING".into(),
            tick_size: "0.1".into(),
        }]
    }
    #[test]
    fn directory_rejects_unknown_precision_and_excludes_spot_and_delivery() {
        let row = json!({"symbol":"BTCUSDT","baseAsset":"BTC","quoteAsset":"USDT","contractType":"PERPETUAL","status":"TRADING","filters":[{"filterType":"PRICE_FILTER","tickSize":"0.1"}]});
        let mut tradfi = row.clone();
        tradfi["symbol"] = json!("XAUUSDT");
        tradfi["contractType"] = json!("TRADIFI_PERPETUAL");
        let mut excluded = row.clone();
        excluded["contractType"] = json!("CURRENT_QUARTER");
        assert_eq!(
            parse_catalog(&json!({"symbols":[row.clone(),tradfi,excluded]}).to_string())
                .unwrap()
                .len(),
            2
        );
        let mut bad = row;
        bad["filters"] = json!([]);
        assert!(parse_catalog(&json!({"symbols":[bad]}).to_string()).is_err());
    }
    #[test]
    fn identity_price_kind_and_source_id_are_not_interchangeable() {
        let keys = HashSet::from([
            MarketKey::binance("BTCUSDT", PriceKind::Last),
            MarketKey::binance("BTCUSDT", PriceKind::Mark),
        ]);
        let mut frame = json!({"stream":"btcusdt@aggTrade","data":{"e":"aggTrade","s":"BTCUSDT","p":"0.1000000000000000001","E":1,"T":1,"a":2,"st":1}});
        assert!(
            matches!(parse_frame(&frame.to_string(),&catalog(),&keys).unwrap(),Some(Parsed::Price{key,trade_id:Some(2),..}) if key.price_kind==PriceKind::Last)
        );
        frame["data"]["st"] = json!(2);
        assert!(parse_frame(&frame.to_string(), &catalog(), &keys).is_err());
        frame["data"]["st"] = json!(1);
        frame["stream"] = json!("btcusdt@markPrice@1s");
        assert!(parse_frame(&frame.to_string(), &catalog(), &keys).is_err());
    }
    #[test]
    fn decoded_ticker_mark_price_and_subscription_replies_keep_protocol_checks() {
        let catalog = catalog();
        let keys = HashSet::from([MarketKey::binance("BTCUSDT", PriceKind::Mark)]);
        let mut ticker = json!({"stream":"btcusdt@ticker","data":{"e":"24hrTicker","s":"BTCUSDT","c":"20.1","P":"1.25","E":100,"st":1}});
        assert!(matches!(
            parse_market_frame(&ticker, &catalog, &keys, "usd_m").unwrap(),
            Some(Parsed::Ticker { symbol, value }) if symbol == "BTCUSDT" && value["time"] == 100
        ));
        ticker["stream"] = json!("ethusdt@ticker");
        assert!(parse_market_frame(&ticker, &catalog, &keys, "usd_m").is_err());

        let mark = json!({"e":"markPriceUpdate","s":"BTCUSDT","p":"20.2","E":101,"st":1});
        assert!(matches!(
            parse_market_frame(&mark, &catalog, &keys, "usd_m").unwrap(),
            Some(Parsed::Price { key, time: 101, .. }) if key.price_kind == PriceKind::Mark
        ));
        assert!(
            parse_market_frame(&json!({"id":1}), &catalog, &keys, "usd_m")
                .unwrap()
                .is_none()
        );
        assert!(
            parse_market_frame(&json!({"id":1,"code":2}), &catalog, &keys, "usd_m")
                .is_err_and(|error| error.starts_with("SUBSCRIBE_FAILED"))
        );
        assert!(parse_frame("{", &catalog, &keys).is_err());
    }
    #[test]
    fn live_lookup_preserves_exact_prices_and_text_decoder_accepts_unsorted_catalogs() {
        let mut ordered = catalog();
        let base = ordered[0].clone();
        ordered.extend([
            Contract {
                symbol: "ETHUSDT".into(),
                status: "BREAK".into(),
                ..base.clone()
            },
            Contract {
                symbol: "SOLUSDT".into(),
                ..base
            },
        ]);
        let keys = HashSet::from([
            MarketKey::binance("BTCUSDT", PriceKind::Mark),
            MarketKey::binance("ETHUSDT", PriceKind::Mark),
        ]);
        let mut mark = json!({"e":"markPriceUpdate","s":"BTCUSDT","p":"20.0000000000000000001","E":101,"st":1});
        let Some(Parsed::Price {
            price: (raw, amount),
            ..
        }) = parse_market_frame(&mark, &ordered, &keys, "usd_m").unwrap()
        else {
            panic!("应接收目录中的标记价");
        };
        assert_eq!(raw, "20.0000000000000000001");
        assert!(amount > alerts::parse_price("20.0000000000000000000").unwrap());

        let mut unsorted = ordered.clone();
        unsorted.reverse();
        assert!(matches!(
            parse_frame(&mark.to_string(), &unsorted, &keys).unwrap(),
            Some(Parsed::Price { price, .. }) if price == raw
        ));

        mark["s"] = json!("ETHUSDT");
        assert!(parse_market_frame(&mark, &ordered, &keys, "usd_m")
            .unwrap()
            .is_none());
        mark["s"] = json!("XRPUSDT");
        assert!(parse_market_frame(&mark, &ordered, &keys, "usd_m")
            .is_err_and(|error| error.starts_with("UNKNOWN_CONTRACT")));
    }
    #[test]
    fn shared_streams_deduplicate_and_unrelated_consumers_keep_their_keys() {
        let a = MarketKey::binance("BTCUSDT", PriceKind::Last);
        let b = MarketKey::binance("BTCUSDT", PriceKind::Mark);
        assert_eq!(streams(&HashSet::from([a.clone(), a, b])).len(), 5);
    }
}
