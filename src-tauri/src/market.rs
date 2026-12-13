//! 币安 USD-M 公开行情：严格解析、共享订阅、连接代次与逐流恢复。
use crate::{
    alerts::{self, Clock, Context, MarketKey, Observation, PriceKind},
    market_rest::{self, Budget, ClockSample},
    network::{self, NetworkConfig},
    store::{err, now_ms, AppResult},
};
use futures_util::{SinkExt, StreamExt};
use serde::{Deserialize, Serialize};
use serde_json::{json, value::RawValue, Value};
use std::{
    borrow::Cow,
    collections::{BTreeSet, HashMap, HashSet},
    sync::{
        atomic::{AtomicBool, AtomicU64, Ordering},
        Arc, Mutex,
    },
    time::{Duration, Instant},
};
use tokio::sync::{mpsc, watch, Notify};
use tokio_tungstenite::tungstenite::Message;
use tokio_util::sync::CancellationToken;

pub(crate) const STREAM_LIMIT: usize = 900;
const CATALOG_MAX_AGE: Duration = Duration::from_secs(600);
const COLD_STREAM_QUERY_BYTES: usize = 2048;
const COLD_PRICE_GRACE: Duration = Duration::from_millis(200);
const RECOVERY_PRICE_GRACE: Duration = Duration::from_millis(400);
const RECOVERY_PRICE_TIMEOUT: Duration = Duration::from_secs(2);
// 标记价订阅按秒推送。连续三个报价有效期都没有有效样本时走已有断线恢复。
const MARK_SILENCE_LIMIT: Duration = Duration::from_secs(30);
const STARTUP_CATALOG_ROWS: usize = 32;
const STARTUP_CATALOG_BYTES: usize = 16 * 1024;
const STARTUP_CATALOG_AGE: Duration = Duration::from_secs(300);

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

#[derive(Deserialize, Serialize)]
struct StartupCatalog {
    network: NetworkConfig,
    source_time: u64,
    rows: Vec<Contract>,
}

fn startup_catalog_setting(market: &str) -> String {
    format!("market_startup_catalog:{market}")
}

impl StartupCatalog {
    fn load(store: &crate::store::Store, market: &str) -> Option<Self> {
        let raw: String = store
            .db
            .lock()
            .ok()?
            .query_row(
                "SELECT value FROM app_settings WHERE key=?1 AND length(CAST(value AS BLOB))<=?2",
                rusqlite::params![startup_catalog_setting(market), STARTUP_CATALOG_BYTES],
                |row| row.get(0),
            )
            .ok()?;
        serde_json::from_str(&raw).ok()
    }

    fn into_current(
        self,
        market: &str,
        config: &Desired,
        source_now: u64,
    ) -> Option<Arc<[Contract]>> {
        let age = source_now.checked_sub(self.source_time)?;
        if self.network != config.network
            || self.source_time == 0
            || age >= STARTUP_CATALOG_AGE.as_millis() as u64
            || self.rows.is_empty()
            || self.rows.len() > STARTUP_CATALOG_ROWS
        {
            return None;
        }
        if !self
            .rows
            .windows(2)
            .all(|pair| pair[0].symbol < pair[1].symbol)
            || self.rows.iter().any(|row| {
                row.market != market
                    || row.status != "TRADING"
                    || row.base_asset.is_empty()
                    || row.quote_asset.is_empty()
                    || (market == "usd_m"
                        && (row.quote_asset != "USDT"
                            || !matches!(
                                row.contract_type.as_str(),
                                "PERPETUAL" | "TRADIFI_PERPETUAL"
                            )))
                    || alerts::parse_price(&row.tick_size).is_err()
            })
            || config.keys.iter().any(|key| {
                key.validate().is_err()
                    || key.market != market
                    || find_sorted_contract(&self.rows, &key.symbol).is_none()
            })
        {
            return None;
        }
        Some(self.rows.into())
    }

    fn save(
        store: &crate::store::Store,
        market: &str,
        config: &Desired,
        source_time: u64,
        catalog: &[Contract],
    ) -> AppResult<()> {
        let symbols: HashSet<_> = config.keys.iter().map(|key| key.symbol.as_str()).collect();
        if symbols.is_empty() || symbols.len() > STARTUP_CATALOG_ROWS {
            return Ok(());
        }
        let rows = catalog
            .iter()
            .filter(|row| row.status == "TRADING" && symbols.contains(row.symbol.as_str()))
            .cloned()
            .collect::<Vec<_>>();
        if rows.len() != symbols.len() {
            store
                .db
                .lock()
                .map_err(err)?
                .execute(
                    "DELETE FROM app_settings WHERE key=?1",
                    [startup_catalog_setting(market)],
                )
                .map_err(err)?;
            return Ok(());
        }
        let raw = serde_json::to_string(&Self {
            network: config.network.clone(),
            source_time,
            rows,
        })
        .map_err(err)?;
        if raw.len() <= STARTUP_CATALOG_BYTES {
            store.save_preference(&startup_catalog_setting(market), &raw)?;
        }
        Ok(())
    }
}

pub fn parse_catalog(text: &str) -> AppResult<Vec<Contract>> {
    parse_market_catalog(text.as_bytes(), "usd_m")
}

fn parse_market_catalog(bytes: &[u8], market: &str) -> AppResult<Vec<Contract>> {
    #[derive(Deserialize)]
    struct Directory<'a> {
        #[serde(borrow)]
        symbols: Option<Vec<&'a RawValue>>,
    }
    #[derive(Default, Deserialize)]
    #[serde(default, rename_all = "camelCase")]
    struct Instrument<'a> {
        symbol: Value,
        base_asset: Value,
        quote_asset: Value,
        contract_type: Value,
        status: Value,
        is_spot_trading_allowed: Value,
        #[serde(borrow)]
        filters: Option<&'a RawValue>,
    }
    #[derive(Default, Deserialize)]
    #[serde(default, rename_all = "camelCase")]
    struct PriceFilter {
        filter_type: Value,
        tick_size: Value,
    }
    let directory: Directory<'_> = serde_json::from_slice(bytes).map_err(err)?;
    let symbols = directory
        .symbols
        .ok_or("PROTOCOL_CHANGED: 目录缺少symbols")?;
    let mut result = Vec::new();
    for entry in symbols {
        if !entry.get().starts_with('{') {
            continue;
        }
        let instrument: Instrument<'_> = serde_json::from_str(entry.get()).map_err(err)?;
        if market == "usd_m"
            && (instrument.quote_asset != "USDT"
                || !matches!(
                    instrument.contract_type.as_str(),
                    Some("PERPETUAL" | "TRADIFI_PERPETUAL")
                ))
        {
            continue;
        }
        if market == "spot"
            && (instrument.is_spot_trading_allowed != true || instrument.status != "TRADING")
        {
            continue;
        }
        let symbol = instrument
            .symbol
            .as_str()
            .ok_or("PROTOCOL_CHANGED: 缺少合约代码")?;
        MarketKey::binance(symbol, PriceKind::Last).validate()?;
        // 目录其余下单限制和权限字段与行情展示无关，跳过其 JSON 结构。
        let filters = instrument
            .filters
            .and_then(|raw| serde_json::from_str::<Vec<&RawValue>>(raw.get()).ok())
            .ok_or("PROTOCOL_CHANGED: 缺少价格步长")?;
        let mut tick_size = Value::Null;
        for raw in filters.into_iter().filter(|raw| raw.get().starts_with('{')) {
            let filter: PriceFilter = serde_json::from_str(raw.get()).map_err(err)?;
            if filter.filter_type == "PRICE_FILTER" {
                tick_size = filter.tick_size;
                break;
            }
        }
        let tick = tick_size.as_str().ok_or("PROTOCOL_CHANGED: 缺少价格步长")?;
        alerts::parse_price(tick)?;
        result.push(Contract {
            symbol: symbol.into(),
            market: market.into(),
            quote_asset: instrument
                .quote_asset
                .as_str()
                .ok_or("PROTOCOL_CHANGED: 缺少计价资产")?
                .into(),
            base_asset: instrument
                .base_asset
                .as_str()
                .ok_or("PROTOCOL_CHANGED: 缺少基础资产")?
                .into(),
            contract_type: instrument.contract_type.as_str().unwrap_or("SPOT").into(),
            status: instrument
                .status
                .as_str()
                .ok_or("PROTOCOL_CHANGED: 缺少合约状态")?
                .into(),
            tick_size: tick.into(),
        });
    }
    if result.is_empty() {
        return Err("DATA_UNAVAILABLE: 无有效币安市场目录".into());
    }
    result.sort_unstable_by(|a, b| a.symbol.cmp(&b.symbol));
    if result
        .windows(2)
        .any(|pair| pair[0].symbol == pair[1].symbol)
    {
        return Err("PROTOCOL_CHANGED: 目录合约重复".into());
    }
    Ok(result)
}

#[derive(Clone, Copy, Default)]
struct WireField<'a>(Option<&'a RawValue>);

impl<'de: 'a, 'a> Deserialize<'de> for WireField<'a> {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: serde::Deserializer<'de>,
    {
        <&'de RawValue>::deserialize(deserializer).map(|raw| Self(Some(raw)))
    }
}

impl<'a> WireField<'a> {
    fn decode<T: Deserialize<'a>>(self) -> Option<T> {
        serde_json::from_str(self.0?.get()).ok()
    }

    fn text(self) -> Option<Cow<'a, str>> {
        #[derive(Deserialize)]
        struct Text<'a>(#[serde(borrow)] Cow<'a, str>);
        self.decode::<Text<'_>>().map(|text| text.0)
    }

    fn number(self) -> Option<u64> {
        self.decode()
    }
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct WireFrame<'a> {
    #[serde(borrow)]
    id: WireField<'a>,
    #[serde(borrow)]
    code: WireField<'a>,
    #[serde(borrow)]
    stream: WireField<'a>,
    #[serde(borrow)]
    data: WireField<'a>,
}

impl<'a> WireFrame<'a> {
    fn read(text: &'a str) -> AppResult<Self> {
        if !text.trim_start().starts_with('{') {
            return Err("PROTOCOL_CHANGED: 行情帧不是对象".into());
        }
        serde_json::from_str(text).map_err(err)
    }

    fn subscription_reply(&self) -> AppResult<Option<WireField<'a>>> {
        if self.id.0.is_none() {
            return Ok(None);
        }
        if self.code.0.is_some() {
            return Err("SUBSCRIBE_FAILED: 交易所拒绝订阅".into());
        }
        Ok(Some(self.id))
    }

    fn payload(&self, text: &'a str) -> &'a str {
        self.data.0.map_or(text, RawValue::get)
    }

    fn fields(&self, text: &'a str) -> AppResult<WireData<'a>> {
        let payload = self.payload(text);
        if !payload.trim_start().starts_with('{') {
            return Ok(WireData::default());
        }
        serde_json::from_str(payload).map_err(err)
    }
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct WireData<'a> {
    #[serde(borrow, rename = "e")]
    event: WireField<'a>,
    #[serde(borrow, rename = "s")]
    symbol: WireField<'a>,
    #[serde(borrow, rename = "st")]
    market: WireField<'a>,
    #[serde(borrow, rename = "cs")]
    contract_status: WireField<'a>,
    #[serde(borrow, rename = "S")]
    session: WireField<'a>,
    #[serde(borrow, rename = "E")]
    event_time: WireField<'a>,
    #[serde(borrow, rename = "t")]
    session_start: WireField<'a>,
    #[serde(borrow, rename = "T")]
    trade_time_or_session_end: WireField<'a>,
    #[serde(borrow, rename = "p")]
    price: WireField<'a>,
    #[serde(borrow, rename = "a")]
    trade_id: WireField<'a>,
    #[serde(borrow, rename = "c")]
    ticker_last: WireField<'a>,
    #[serde(borrow, rename = "P")]
    ticker_change: WireField<'a>,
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
    parse_frame_text(
        text,
        desired,
        "usd_m",
        |symbol| catalog.iter().find(|contract| contract.symbol == symbol),
        |raw, _| raw.to_owned(),
    )
}

pub(crate) fn find_sorted_contract<'a>(
    catalog: &'a [Contract],
    symbol: &str,
) -> Option<&'a Contract> {
    catalog
        .binary_search_by(|contract| contract.symbol.as_str().cmp(symbol))
        .ok()
        .map(|index| &catalog[index])
}

type LivePrice = (String, alerts::Price);

fn parse_market_frame(
    text: &str,
    catalog: &[Contract],
    desired: &HashSet<MarketKey>,
    market: &str,
) -> AppResult<Option<Parsed<LivePrice>>> {
    parse_frame_text(
        text,
        desired,
        market,
        |symbol| find_sorted_contract(catalog, symbol),
        |raw, amount| (raw.to_owned(), amount),
    )
}

fn parse_frame_text<'a, P>(
    text: &str,
    desired: &HashSet<MarketKey>,
    market: &str,
    find_contract: impl FnOnce(&str) -> Option<&'a Contract>,
    map_price: impl FnOnce(&str, alerts::Price) -> P,
) -> AppResult<Option<Parsed<P>>> {
    let wire = WireFrame::read(text)?;
    if wire.subscription_reply()?.is_some() {
        return Ok(None);
    }
    parse_frame_with(
        &wire,
        &wire.fields(text)?,
        desired,
        market,
        find_contract,
        map_price,
    )
}

fn stream_matches(name: &str, symbol: &str, kind: &str) -> bool {
    name.split_once('@')
        .is_some_and(|(wire_symbol, wire_kind)| {
            wire_kind == kind
                && if symbol.is_ascii() {
                    wire_symbol.eq_ignore_ascii_case(symbol)
                        && !wire_symbol.bytes().any(|byte| byte.is_ascii_uppercase())
                } else {
                    wire_symbol == symbol.to_lowercase()
                }
        })
}

fn parse_frame_with<'a, P>(
    wire: &WireFrame<'_>,
    data: &WireData<'_>,
    desired: &HashSet<MarketKey>,
    market: &str,
    find_contract: impl FnOnce(&str) -> Option<&'a Contract>,
    map_price: impl FnOnce(&str, alerts::Price) -> P,
) -> AppResult<Option<Parsed<P>>> {
    let stream_name = wire.stream.text();
    let event = data.event.text();
    let known_session = matches!(
        event.as_deref(),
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
        && (stream_name.as_deref() == Some("tradingSession")
            || (stream_name.is_none() && known_session))
    {
        // 交易时段是附属数据，未知类型或缺字段时只跳过本帧。
        let (Some(session), Some(start), Some(end), Some(time)) = (
            data.session.text(),
            data.session_start.number(),
            data.trade_time_or_session_end.number(),
            data.event_time.number(),
        ) else {
            return Ok(None);
        };
        if !known_session
            || !matches!(
                session.as_ref(),
                "PRE_MARKET" | "REGULAR" | "AFTER_MARKET" | "OVERNIGHT" | "NO_TRADING"
            )
        {
            return Ok(None);
        }
        return Ok(Some(Parsed::Session {
            event: event.expect("已识别交易时段类型").into_owned(),
            value: json!({"session":session,"start":start,"end":end,"time":time}),
        }));
    }
    let event = event.as_deref().ok_or("PROTOCOL_CHANGED: 缺少事件类型")?;
    let symbol = data.symbol.text().ok_or("PROTOCOL_CHANGED: 行情缺少合约")?;
    let symbol = symbol.as_ref();
    // 当前合并市场协议明确带st；缺失时也不猜测市场身份。
    if event == "contractInfo" && data.market.number() == Some(2) {
        return Ok(None);
    }
    if market == "usd_m" && data.market.number() != Some(1)
        || market == "spot" && data.market.0.is_some()
    {
        return Err("WRONG_MARKET: USD-M行情缺少或不匹配st=1".into());
    }
    if market == "usd_m" && event == "contractInfo" {
        return Ok(Some(Parsed::ContractUpdate {
            symbol: symbol.into(),
            status: data
                .contract_status
                .text()
                .ok_or("PROTOCOL_CHANGED: 合约状态缺失")?
                .into_owned(),
        }));
    }
    let Some(contract) = find_contract(symbol) else {
        return Err("UNKNOWN_CONTRACT: 报价不在当前目录".into());
    };
    if contract.status != "TRADING" {
        return Ok(None);
    }
    let time = data
        .event_time
        .number()
        .filter(|t| *t > 0)
        .ok_or("PROTOCOL_CHANGED: 缺少事件时间")?;
    let (kind, stream) = match event {
        "aggTrade" => (PriceKind::Last, "aggTrade"),
        "markPriceUpdate" if market == "usd_m" => (PriceKind::Mark, "markPrice@1s"),
        "24hrTicker" => {
            if !desired.iter().any(|k| k.symbol == symbol) {
                return Ok(None);
            }
            let last = data
                .ticker_last
                .text()
                .ok_or("INVALID_PRICE: 缺少Last统计价")?;
            alerts::parse_price(&last)?;
            if stream_name
                .as_deref()
                .is_some_and(|s| !stream_matches(s, symbol, "ticker"))
            {
                return Err("WRONG_MARKET: 统计流名称不一致".into());
            }
            return Ok(Some(Parsed::Ticker {
                symbol: symbol.into(),
                value: json!({"priceKind":"last","changePercent":data.ticker_change.decode::<Value>(),"last":last,"time":time}),
            }));
        }
        _ => return Err("PROTOCOL_CHANGED: 未识别的行情事件".into()),
    };
    if stream_name
        .as_deref()
        .is_some_and(|name| !stream_matches(name, symbol, stream))
    {
        return Err("WRONG_MARKET: 流名称与载荷不一致".into());
    }
    let key = MarketKey {
        market: market.into(),
        ..MarketKey::binance(symbol, kind)
    };
    if !desired.contains(&key) {
        return Ok(None);
    }
    let price = data.price.text().ok_or("INVALID_PRICE: 缺少价格")?;
    let amount = alerts::parse_price(&price)?;
    Ok(Some(Parsed::Price {
        key,
        price: map_price(&price, amount),
        time: if kind == PriceKind::Last {
            data.trade_time_or_session_end
                .number()
                .filter(|t| *t > 0 && *t <= time)
                .ok_or("PROTOCOL_CHANGED: 成交时间无效")?
        } else {
            time
        },
        trade_id: if kind == PriceKind::Last {
            Some(
                data.trade_id
                    .number()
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
type IndexedTickers = HashMap<String, (u64, Value)>;
type ViewRowMark = (Option<(u64, u8)>, Option<(u64, bool)>);

fn serialize_tickers<S>(tickers: &IndexedTickers, serializer: S) -> Result<S::Ok, S::Error>
where
    S: serde::Serializer,
{
    use serde::ser::SerializeMap;
    let mut map = serializer.serialize_map(Some(tickers.len()))?;
    for (symbol, (_, value)) in tickers {
        map.serialize_entry(symbol, value)?;
    }
    map.end()
}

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

fn serialize_catalog<S>(catalog: &Arc<[Contract]>, serializer: S) -> Result<S::Ok, S::Error>
where
    S: serde::Serializer,
{
    catalog.as_ref().serialize(serializer)
}

#[derive(Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Snapshot {
    pub sessions: HashMap<String, Value>,
    #[serde(serialize_with = "serialize_catalog")]
    pub catalog: Arc<[Contract]>,
    #[serde(skip)]
    catalog_sample: Option<CatalogSample>,
    #[serde(skip)]
    pub(crate) catalog_revision: u64,
    #[serde(serialize_with = "serialize_quotes")]
    quotes: IndexedQuotes,
    #[serde(serialize_with = "serialize_tickers")]
    tickers: IndexedTickers,
    #[serde(skip)]
    ticker_revision: u64,
    #[serde(skip)]
    view_revision: u64,
    #[serde(skip)]
    startup_prices: bool,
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

#[derive(PartialEq, Eq)]
pub(crate) struct ViewMark {
    state: u64,
    clock_ready: bool,
    rows: Vec<ViewRowMark>,
}

fn quote_quality<'a>(
    state: &Snapshot,
    quote: &'a Quote,
    mono: u64,
    source_now: Option<u64>,
) -> (&'a str, u64) {
    let age = mono
        .saturating_sub(quote.received)
        .max(source_now.map_or(0, |now| now.saturating_sub(quote.source_utc_ms)));
    let display_ready = state.status == "connected"
        || (state.startup_prices && state.status == "connecting" && state.generation == 0);
    let quality = if !display_ready
        || quote.generation != state.generation
        || source_now.is_none_or(|now| quote.source_utc_ms > now.saturating_add(5_000))
    {
        "unavailable"
    } else if age > 10_000 {
        "stale"
    } else {
        &quote.quality
    };
    (quality, age)
}

#[derive(Deserialize)]
struct DisplayPrice {
    symbol: String,
    price: String,
    time: u64,
}

async fn load_display_prices(
    store: Option<&crate::store::Store>,
    config: &NetworkConfig,
    market: &str,
    url: Option<&str>,
) -> Option<Vec<DisplayPrice>> {
    let body = tokio::time::timeout(
        RECOVERY_PRICE_TIMEOUT,
        market_rest::get(store, config, Budget::for_market(market), url?, 256 * 1024),
    )
    .await
    .ok()?
    .ok()?;
    serde_json::from_slice(&body).ok()
}

impl Snapshot {
    fn record_quote(&mut self, quote: Quote, source_now: u64) -> bool {
        if self.quotes.get(&quote.key).is_some_and(|(_, previous)| {
            previous.generation == quote.generation && previous.source_utc_ms > quote.source_utc_ms
        }) {
            return false;
        }
        self.received += 1;
        self.source_now = Some(source_now);
        if let Some(entry) = self.quotes.get_mut(&quote.key) {
            *entry = (self.received, quote);
        } else {
            self.quotes
                .insert(quote.key.clone(), (self.received, quote));
        }
        true
    }

    fn needs_recovery_price(&self, key: &MarketKey) -> bool {
        key.price_kind == PriceKind::Last
            && self
                .quotes
                .get(key)
                .is_none_or(|(_, quote)| quote.generation != self.generation)
    }

    fn seed_recovery_prices(
        &mut self,
        rows: Vec<DisplayPrice>,
        keys: &HashSet<MarketKey>,
        source_now: u64,
        received: u64,
    ) -> Vec<String> {
        if self.status != "connected" {
            return Vec::new();
        }
        self.seed_display_prices(rows, keys, source_now, received)
    }

    fn seed_startup_prices(
        &mut self,
        rows: Vec<DisplayPrice>,
        keys: &HashSet<MarketKey>,
        source_now: u64,
        received: u64,
    ) -> Vec<String> {
        if self.status != "connecting" || self.generation != 0 {
            return Vec::new();
        }
        let seeded = self.seed_display_prices(rows, keys, source_now, received);
        self.startup_prices |= !seeded.is_empty();
        seeded
    }

    fn seed_display_prices(
        &mut self,
        rows: Vec<DisplayPrice>,
        keys: &HashSet<MarketKey>,
        source_now: u64,
        received: u64,
    ) -> Vec<String> {
        let mut seeded = Vec::new();
        for DisplayPrice {
            symbol,
            price,
            time,
        } in rows
        {
            let key = MarketKey::binance(&symbol, PriceKind::Last);
            if !keys.contains(&key)
                || !self.needs_recovery_price(&key)
                || self
                    .quotes
                    .get(&key)
                    .is_some_and(|(_, old)| time < old.source_utc_ms)
                || time == 0
                || time > source_now.saturating_add(5_000)
                || source_now.saturating_sub(time) > 10_000
                || alerts::parse_price(&price).is_err()
            {
                continue;
            }
            self.record_quote(
                Quote {
                    key,
                    price,
                    source_utc_ms: time,
                    generation: self.generation,
                    quality: "fresh".into(),
                    direction: None,
                    received,
                },
                source_now,
            );
            seeded.push(symbol);
        }
        seeded
    }

    fn retain_quotes(&mut self, keys: &HashSet<MarketKey>) {
        self.quotes.retain(|key, _| keys.contains(key));
        self.tickers
            .retain(|symbol, _| keys.iter().any(|key| &key.symbol == symbol));
    }

    pub(crate) fn update_catalog(&mut self, catalog: Vec<Contract>) -> Arc<[Contract]> {
        if self.catalog.as_ref() != catalog.as_slice() {
            self.catalog = catalog.into();
            self.catalog_revision += 1;
        }
        self.catalog.clone()
    }

    fn catalog_is_fresh(&self, config: &Desired, now: Instant) -> bool {
        self.catalog_sample.as_ref().is_some_and(|sample| {
            sample.network == config.network
                && sample.refresh == config.reconnect
                && now.saturating_duration_since(sample.checked_at) < CATALOG_MAX_AGE
        })
    }

    fn reusable_catalog(&self, config: &Desired, now: Instant) -> Option<Arc<[Contract]>> {
        self.catalog_is_fresh(config, now)
            .then(|| self.catalog.clone())
    }
}

pub struct Feed {
    pub market: &'static str,
    alerts_only: bool,
    queue: Option<mpsc::WeakSender<Input>>,
    // 单个规则消费任务写入。偶数表示等下一笔，奇数表示正在处理。
    pub(crate) consumer_step: AtomicU64,
    pub processing: Mutex<()>,
    pub desired: watch::Sender<Desired>,
    pub state: Arc<Mutex<Snapshot>>,
    pub(crate) view_updates: watch::Sender<()>,
    pub(crate) serial_handshake: AtomicBool,
    pub(crate) ignore_startup_catalog: AtomicBool,
    pub(crate) skip_recovery_prices: AtomicBool,
    pub(crate) skip_startup_prices: AtomicBool,
    pub(crate) trace_recovery_prices: AtomicBool,
    pub generation: Arc<AtomicU64>,
    pub cancel: CancellationToken,
    pub origin: Instant,
    source_clock: Mutex<Option<(u64, Instant)>>,
    catalog_requested: AtomicBool,
    catalog_demand: Notify,
    rest_recovery: RestRecovery,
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
    }) = parse_market_frame(&frame.to_string(), &catalog, &keys, feed.market)?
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
                consumer_step: AtomicU64::new(0),
                processing: Mutex::new(()),
                desired,
                state: Default::default(),
                view_updates: watch::channel(()).0,
                serial_handshake: AtomicBool::new(false),
                ignore_startup_catalog: AtomicBool::new(false),
                skip_recovery_prices: AtomicBool::new(false),
                skip_startup_prices: AtomicBool::new(false),
                trace_recovery_prices: AtomicBool::new(false),
                generation: Arc::new(AtomicU64::new(0)),
                cancel: CancellationToken::new(),
                origin: Instant::now(),
                source_clock: Mutex::new(None),
                catalog_requested: AtomicBool::new(false),
                catalog_demand: Notify::new(),
                rest_recovery: RestRecovery::default(),
                candles: Default::default(),
            }),
            rx,
        )
    }
    pub fn snapshot(&self) -> AppResult<Value> {
        self.snapshot_inner(None)
    }

    pub(crate) fn request_catalog(&self) {
        let config = self.desired.borrow().clone();
        let fresh = self
            .state
            .lock()
            .is_ok_and(|state| state.catalog_is_fresh(&config, Instant::now()));
        if !fresh && !self.catalog_requested.swap(true, Ordering::AcqRel) {
            self.catalog_demand.notify_one();
        }
    }
    fn queue_depth(&self) -> usize {
        self.queue
            .as_ref()
            .and_then(mpsc::WeakSender::upgrade)
            .map(|s| s.max_capacity() - s.capacity())
            .unwrap_or(0)
    }

    pub(crate) fn pending_step(&self) -> Option<u64> {
        let step = self.consumer_step.load(Ordering::Relaxed);
        (step % 2 == 1 || self.queue_depth() != 0).then_some(step)
    }

    pub(crate) fn health(&self) -> AppResult<Value> {
        let state = self.state.lock().map_err(err)?;
        let latest = state
            .quotes
            .values()
            .filter(|(_, q)| q.generation == state.generation)
            .map(|(_, q)| q.source_utc_ms)
            .max();
        Ok(json!({
            "status":state.status,"error":state.error,"generation":state.generation,
            "subscriptions":state.subscriptions,"received":state.received,
            "lastQuoteUtcMs":latest,"queueDepth":self.queue_depth(),
            "interruptions":state.interruptions,"queueOverflows":state.queue_overflows,
        }))
    }
    pub fn snapshot_for(&self, keys: &HashSet<MarketKey>) -> AppResult<Value> {
        self.snapshot_inner(Some(keys))
    }

    pub(crate) fn frame_quote(
        &self,
        key: &MarketKey,
    ) -> AppResult<(Option<u64>, Option<(String, u64, bool)>)> {
        let state = self.state.lock().map_err(err)?;
        let now = Instant::now();
        let quote = state.quotes.get(key).map(|(_, quote)| {
            let (quality, _) = quote_quality(
                &state,
                quote,
                now.duration_since(self.origin).as_millis() as u64,
                self.source_now_at(now),
            );
            (quote.price.clone(), quote.source_utc_ms, quality == "fresh")
        });
        Ok((
            (state.status == "connected").then_some(state.generation),
            quote,
        ))
    }

    pub(crate) fn view_mark(&self, keys: &HashSet<MarketKey>) -> AppResult<(ViewMark, Duration)> {
        let state = self.state.lock().map_err(err)?;
        let now = Instant::now();
        let mono = now.duration_since(self.origin).as_millis() as u64;
        let source_now = self.source_now_at(now);
        let mut wait = 5_000;
        let rows = keys
            .iter()
            .filter(|key| key.market == self.market)
            .map(|key| {
                let quote = state.quotes.get(key).map(|(sequence, quote)| {
                    let (quality, age) = quote_quality(&state, quote, mono, source_now);
                    if quality == "fresh" {
                        wait = wait.min(10_001 - age);
                    }
                    (
                        *sequence,
                        match quality {
                            "unavailable" => 0,
                            "stale" => 1,
                            _ => 2,
                        },
                    )
                });
                let ticker = state.tickers.get(&key.symbol).map(|(revision, ticker)| {
                    let age = source_now
                        .zip(ticker["time"].as_u64())
                        .map(|(now, time)| now.saturating_sub(time));
                    let fresh = state.status == "connected" && age.is_some_and(|age| age <= 10_000);
                    if let Some(age) = age.filter(|_| fresh) {
                        wait = wait.min(10_001 - age);
                    }
                    (*revision, fresh)
                });
                (quote, ticker)
            })
            .collect();
        Ok((
            ViewMark {
                state: state.view_revision,
                clock_ready: source_now.is_some(),
                rows,
            },
            Duration::from_millis(wait),
        ))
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
                .map(|(symbol, (_, ticker))| (symbol, ticker))
                .collect::<HashMap<_, _>>();
            json!({"sessions":state.sessions,"quotes":quotes,"tickers":tickers,"status":state.status,"error":state.error,"generation":state.generation,"subscriptions":state.subscriptions,"received":state.received,"interruptions":state.interruptions,"queueOverflows":state.queue_overflows})
        } else {
            serde_json::to_value(&*state).map_err(err)?
        };
        let mono = self.origin.elapsed().as_millis() as u64;
        let source_now = self.source_now();
        for (row, q) in v["quotes"].as_array_mut().unwrap().iter_mut().zip(quotes) {
            let (quality, age) = quote_quality(&state, q, mono, source_now);
            row["quality"] = json!(quality);
            row["ageMs"] = json!(age);
        }
        v["sourceNow"] = json!(source_now);
        v["queueDepth"] = json!(self.queue_depth());
        Ok(v)
    }

    fn view_changed(&self) {
        let _ = self.view_updates.send(());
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
            if s.status == status && s.error == error {
                return;
            }
            s.status = status.into();
            s.error = error;
            s.view_revision += 1;
        }
        self.view_changed();
        self.candles.updates.connection_changed();
    }
    fn invalidate(&self) {
        let _guard = self.processing.lock().unwrap_or_else(|e| e.into_inner());
        let g = self.generation.fetch_add(1, Ordering::SeqCst) + 1;
        if let Ok(mut s) = self.state.lock() {
            s.generation = g;
            s.startup_prices = false;
            s.interruptions += 1;
            s.status = "reconnecting".into();
            s.view_revision += 1;
        }
        self.view_changed();
        self.candles.updates.connection_changed();
    }
    pub fn reconnect(&self) {
        self.invalidate();
        self.desired.send_modify(|d| d.reconnect += 1);
    }

    pub(crate) fn observe_history_transport(&self, network: &NetworkConfig, succeeded: bool) {
        if self.desired.borrow().network != *network {
            return;
        }
        if self
            .state
            .lock()
            .is_ok_and(|state| state.status == "reconnecting")
        {
            self.rest_recovery.observe(succeeded);
        }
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
pub(crate) struct Endpoints {
    pub(crate) time: String,
    pub(crate) catalog: String,
    pub(crate) ws: String,
    pub(crate) last_prices: Option<String>,
}
impl Default for Endpoints {
    fn default() -> Self {
        Self {
            time: "https://fapi.binance.com/fapi/v1/time".into(),
            catalog: "https://fapi.binance.com/fapi/v1/exchangeInfo".into(),
            ws: "wss://fstream.binance.com/market/stream".into(),
            last_prices: Some("https://fapi.binance.com/fapi/v2/ticker/price".into()),
        }
    }
}

#[derive(Default)]
struct RetryBackoff {
    failures: usize,
    route_missing: bool,
    recovered_clock: Option<RecoveredClock>,
    recovered_rest: bool,
}

struct RecoveredClock {
    network: NetworkConfig,
    reconnect: u64,
    sample: ClockSample,
}

const MIN_CLOCK_PROBE_BACKOFF: Duration = Duration::from_secs(8);
const CLOCK_PROBE_FIRST_DELAY: Duration = Duration::from_millis(1_500);
const CLOCK_PROBE_INTERVAL: Duration = Duration::from_secs(3);
// 复网后的新 TLS 连接可能超过两秒，仍需低于交易所校时允许的五秒往返上限。
const CLOCK_PROBE_TIMEOUT: Duration = Duration::from_millis(4_500);

#[derive(Default, PartialEq, Eq)]
enum RestRecoveryState {
    #[default]
    WaitingForFailure,
    WaitingForSuccess {
        clock_failed: bool,
    },
    Ready,
    Used,
}

#[derive(Default)]
struct RestRecovery {
    state: Mutex<RestRecoveryState>,
    ready: Notify,
}

impl RestRecovery {
    fn observe(&self, succeeded: bool) {
        let mut state = self.state.lock().unwrap_or_else(|error| error.into_inner());
        match (&*state, succeeded) {
            (RestRecoveryState::WaitingForFailure, false) => {
                *state = RestRecoveryState::WaitingForSuccess {
                    clock_failed: false,
                };
            }
            (RestRecoveryState::WaitingForSuccess { .. }, true) => {
                *state = RestRecoveryState::Ready;
                self.ready.notify_one();
            }
            _ => (),
        }
    }

    fn reset(&self) {
        *self.state.lock().unwrap_or_else(|error| error.into_inner()) =
            RestRecoveryState::default();
    }

    fn awaiting_clock(&self) -> bool {
        *self.state.lock().unwrap_or_else(|error| error.into_inner())
            == RestRecoveryState::WaitingForSuccess { clock_failed: true }
    }

    fn clock_failed(&self) {
        let mut state = self.state.lock().unwrap_or_else(|error| error.into_inner());
        if matches!(
            *state,
            RestRecoveryState::WaitingForFailure | RestRecoveryState::WaitingForSuccess { .. }
        ) {
            *state = RestRecoveryState::WaitingForSuccess { clock_failed: true };
        }
    }

    fn clock_confirmed(&self) -> bool {
        let mut state = self.state.lock().unwrap_or_else(|error| error.into_inner());
        if matches!(
            *state,
            RestRecoveryState::WaitingForSuccess { .. } | RestRecoveryState::Ready
        ) {
            *state = RestRecoveryState::Used;
            return true;
        }
        false
    }

    async fn wait(&self) {
        loop {
            let ready = self.ready.notified();
            {
                let mut state = self.state.lock().unwrap_or_else(|error| error.into_inner());
                if *state == RestRecoveryState::Ready {
                    *state = RestRecoveryState::Used;
                    return;
                }
            }
            ready.await;
        }
    }
}

impl RetryBackoff {
    fn take_clock(&mut self, config: &Desired) -> Option<ClockSample> {
        let clock = self.recovered_clock.take()?;
        (clock.network == config.network
            && clock.reconnect == config.reconnect
            && clock.sample.1.elapsed() <= Duration::from_secs(5))
        .then_some(clock.sample)
    }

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

async fn wait_for_exchange_clock(
    feed: &Feed,
    config: &Desired,
    endpoints: &Endpoints,
    store: Option<&crate::store::Store>,
) -> ClockSample {
    let budget = Budget::for_market(feed.market);
    let started = tokio::time::Instant::now();
    let mut next_probe = started + CLOCK_PROBE_FIRST_DELAY;
    let mut attempts = 0;
    let mut timeouts = 0;
    loop {
        tokio::time::sleep_until(next_probe).await;
        if !feed.rest_recovery.awaiting_clock() {
            break;
        }
        let sent_at = tokio::time::Instant::now();
        // 两次发起之间至少相隔一个周期。请求超时本身占用本轮周期。
        next_probe = sent_at + CLOCK_PROBE_INTERVAL;
        attempts += 1;
        match market_rest::exchange_clock(
            store,
            &config.network,
            budget,
            &endpoints.time,
            CLOCK_PROBE_TIMEOUT,
        )
        .await
        {
            Ok(clock) if feed.rest_recovery.clock_confirmed() => {
                log_market_phase(
                    store,
                    feed,
                    "clock-probe-ready",
                    json!({
                        "attempts":attempts,
                        "timeouts":timeouts,
                        "requestMs":sent_at.elapsed().as_millis(),
                        "elapsedMs":started.elapsed().as_millis()
                    }),
                );
                return clock;
            }
            Err(error) if error.transport_failed() => {
                if matches!(error, network::ResponseError::Transport(request) if request.is_timeout())
                {
                    timeouts += 1;
                }
            }
            _ => break,
        }
    }
    // 其他分支继续等待原定退避、网络设置变化或被动恢复信号。
    std::future::pending().await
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

// 心跳、其他合约和过时报价都不能证明本规则的数据还在更新。
// 成交价可能长期没有成交，不对它作周期性推送假设。
#[derive(Default)]
struct MarkWatch {
    last_valid: HashMap<MarketKey, Instant>,
}

impl MarkWatch {
    fn sync(&mut self, keys: &HashSet<MarketKey>, now: Instant) {
        self.last_valid.retain(|key, _| keys.contains(key));
        for key in keys {
            if key.market == "usd_m" && key.price_kind == PriceKind::Mark {
                self.last_valid.entry(key.clone()).or_insert(now);
            }
        }
    }

    fn received(&mut self, key: &MarketKey, now: Instant) {
        if let Some(last) = self.last_valid.get_mut(key) {
            *last = now;
        }
    }

    fn check(&self, now: Instant) -> AppResult<()> {
        if self
            .last_valid
            .values()
            .any(|last| now.saturating_duration_since(*last) >= MARK_SILENCE_LIMIT)
        {
            return Err("MARK_PRICE_TIMEOUT: 标记价流连续 30 秒无有效报价，重新连接".into());
        }
        Ok(())
    }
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
            catalog: "https://data-api.binance.vision/api/v3/exchangeInfo?showPermissionSets=false&symbolStatus=TRADING".into(),
            ws: "wss://data-stream.binance.vision/stream".into(),
            last_prices: None,
        }
    } else {
        Endpoints::default()
    };
    run_endpoints(feed, desired, tx, endpoints, store).await;
}
pub(crate) async fn run_endpoints(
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
        if config.keys.is_empty() {
            if let Ok(mut state) = feed.state.lock() {
                state.quotes.clear();
                state.tickers.clear();
                state.subscriptions = 0;
            }
            if !feed.catalog_requested.load(Ordering::Acquire) {
                feed.status("idle", None);
                tokio::select! { biased;
                    _ = feed.cancel.cancelled() => break,
                    _ = desired.changed() => {},
                    _ = feed.catalog_demand.notified() => {},
                }
                continue;
            }
        }
        let result = tokio::select! {
            biased;
            _=feed.cancel.cancelled()=>Err("CANCELLED".into()),
            result=connection(&feed, &mut desired, &config, tx.as_ref(), &endpoints, store.as_deref(), &mut retry)=>result,
        };
        if !config.keys.is_empty() {
            feed.invalidate();
        }
        if feed.cancel.is_cancelled() {
            break;
        }
        let limited = match result {
            Ok(()) => {
                let current = desired.borrow();
                if current.network != config.network || current.reconnect != config.reconnect {
                    feed.rest_recovery.reset();
                }
                retry = RetryBackoff::default();
                continue;
            }
            Err(error) => {
                let limited = error.starts_with("RATE_LIMITED:");
                feed.status("reconnecting", Some(error));
                limited
            }
        };
        let delay = retry.next_delay();
        let probe_clock = delay >= MIN_CLOCK_PROBE_BACKOFF
            && !limited
            && !retry.route_missing
            && !config.keys.is_empty()
            && feed.rest_recovery.awaiting_clock();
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
            _=desired.changed()=>{
                if desired.borrow().network != config.network || desired.borrow().reconnect != config.reconnect {
                    feed.rest_recovery.reset();
                }
                retry = RetryBackoff::default(); "subscription-changed"
            },
            _=retry.wait_for_route_recovery(network::has_default_route), if cfg!(windows)=>{
                log_market_phase(store.as_deref(), &feed, "route-restored", json!({}));
                "route-restored"
            },
            // 借用真实 REST 成功的恢复信号，每次断线最多提前尝试一次，保留后续退避。
            _=feed.rest_recovery.wait()=>{
                retry.recovered_rest = true;
                "rest-recovered"
            },
            sample=wait_for_exchange_clock(&feed, &config, &endpoints, store.as_deref()), if probe_clock=>{
                retry.recovered_clock = Some(RecoveredClock {
                    network: config.network.clone(),
                    reconnect: config.reconnect,
                    sample,
                });
                "clock-probe-recovered"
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

// 即使对端停止读取，订阅和心跳写入也不能无限阻塞整个连接的超时检测。
async fn write_control(
    operation: impl std::future::Future<Output = Result<(), tokio_tungstenite::tungstenite::Error>>,
) -> AppResult<()> {
    tokio::time::timeout(Duration::from_secs(10), operation)
        .await
        .map_err(|_| "CONTROL_TIMEOUT: 行情连接写入超时")?
        .map_err(err)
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
    feed.status("connecting", None);
    let cancel = feed.cancel.child_token();
    let connecting_at = Instant::now();
    let supported = |catalog: &[Contract], keys: &HashSet<MarketKey>| {
        keys.iter()
            .filter(|key| {
                find_sorted_contract(catalog, &key.symbol)
                    .is_some_and(|entry| entry.status == "TRADING")
            })
            .cloned()
            .collect::<HashSet<_>>()
    };
    let cached = feed
        .state
        .lock()
        .map_err(err)?
        .reusable_catalog(config, connecting_at);
    let reuse_in_memory = cached.is_some();
    let serial_handshake = feed.serial_handshake.load(Ordering::Relaxed);
    // 独立警报核心和同进程警报验收沿用完整联网目录。
    let display_store = store.filter(|_| !feed.alerts_only && tx.is_none());
    let startup_catalog = display_store
        .filter(|_| {
            !serial_handshake
                && !reuse_in_memory
                && !config.keys.is_empty()
                && config.reconnect == 0
                && feed.generation.load(Ordering::Relaxed) == 0
                && !feed.ignore_startup_catalog.load(Ordering::Relaxed)
        })
        .and_then(|store| StartupCatalog::load(store, feed.market));
    let save_catalog = |source: u64, anchor: Instant, catalog: &[Contract]| {
        if let Some(store) = display_store.filter(|_| !reuse_in_memory) {
            let at = source.saturating_add(anchor.elapsed().as_millis() as u64);
            if let Err(error) = StartupCatalog::save(store, feed.market, config, at, catalog) {
                let _ = store.log("market", &format!("保存启动目录：{error}"));
            }
        }
    };
    let cold_display_streams = if !serial_handshake
        && !feed.alerts_only
        && cached.is_none()
        && !config.keys.is_empty()
        && retry.failures == 0
        && feed.generation.load(Ordering::Relaxed) == 0
    {
        // 仅对短小的自选订阅提前发送 URL，避免扩大请求行或跳过目录检查。
        feed.connection_streams(&config.keys)
            .ok()
            .filter(|streams| {
                streams.iter().all(|stream| stream.is_ascii())
                    && streams.iter().map(|stream| stream.len() + 1).sum::<usize>()
                        <= COLD_STREAM_QUERY_BYTES
            })
    } else {
        None
    };
    let validate_cold_streams = cold_display_streams.is_some();
    let early_streams = if config.keys.is_empty() || serial_handshake {
        None
    } else if let Some(catalog) = &cached {
        let streams = feed.connection_streams(&supported(catalog, &config.keys))?;
        (!streams.is_empty()).then_some(streams)
    } else {
        Some(cold_display_streams.unwrap_or_default())
    };
    let recovered_clock = retry.take_clock(config);
    let recovered_rest = std::mem::take(&mut retry.recovered_rest);
    let calibrate_clock = async {
        if let Some(clock) = recovered_clock {
            return Ok::<_, String>(clock);
        }
        let budget = Budget::for_market(feed.market);
        match market_rest::exchange_clock(
            store,
            &config.network,
            budget,
            &endpoints.time,
            Duration::from_secs(15),
        )
        .await
        {
            Ok(clock) => {
                feed.rest_recovery.clock_confirmed();
                Ok(clock)
            }
            Err(error) => {
                if error.transport_failed() {
                    feed.rest_recovery.clock_failed();
                }
                Err(error.into())
            }
        }
    };
    let load_catalog = async {
        let budget = Budget::for_market(feed.market);
        let catalog = match cached {
            Some(catalog) => catalog,
            None => {
                let start = Instant::now();
                let payload = market_rest::bootstrap(
                    store,
                    &config.network,
                    budget,
                    &endpoints.catalog,
                    &cancel,
                )
                .await?;
                let wire_bytes = payload.wire.len();
                let gzip = payload.gzip;
                let download_ms = start.elapsed().as_millis();
                let market = feed.market;
                let (catalog, decoded_bytes, decode_ms, parse_ms) =
                    tokio::task::spawn_blocking(move || {
                        let decoding = Instant::now();
                        let decoded = payload.decode()?;
                        let parsing = Instant::now();
                        let catalog = parse_market_catalog(&decoded, market)?;
                        Ok::<_, String>((
                            catalog,
                            decoded.len(),
                            parsing.duration_since(decoding).as_millis(),
                            parsing.elapsed().as_millis(),
                        ))
                    })
                    .await
                    .map_err(err)??;
                let mut state = feed.state.lock().map_err(err)?;
                let catalog = state.update_catalog(catalog);
                state.catalog_sample = Some(CatalogSample {
                    checked_at: Instant::now(),
                    network: config.network.clone(),
                    refresh: config.reconnect,
                });
                drop(state);
                log_market_phase(
                    store,
                    feed,
                    "quote-directory-ready",
                    json!({
                    "wireBytes":wire_bytes,"decodedBytes":decoded_bytes,"gzip":gzip,
                    "downloadMs":download_ms,"decodeMs":decode_ms,"parseMs":parse_ms,
                    "elapsedMs":start.elapsed().as_millis(),
                    "onDemand":config.keys.is_empty()}),
                );
                catalog
            }
        };
        feed.catalog_requested.store(false, Ordering::Release);
        Ok::<_, String>(catalog)
    };
    if config.keys.is_empty() {
        tokio::select! { biased;
            _ = desired.changed() => return Ok(()),
            catalog = load_catalog => catalog?,
        };
        feed.status("idle", None);
        return Ok(());
    }
    tokio::pin!(load_catalog);
    let handshake = async |streams: &BTreeSet<String>| {
        let mut url = url::Url::parse(&endpoints.ws).map_err(err)?;
        if !streams.is_empty() {
            let names = streams
                .iter()
                .map(String::as_str)
                .collect::<Vec<_>>()
                .join("/");
            url.set_query(Some(&format!("streams={names}")));
        }
        let start = Instant::now();
        log_market_phase(
            store,
            feed,
            "websocket-handshake-start",
            json!({
            "bootstrapMs":connecting_at.elapsed().as_millis(),"initialStreams":streams.len(),
            "initialCandleStreams":streams.iter().filter(|stream| stream.contains("@kline_")).count()}),
        );
        let mut socket = network::connect_ws_outcome(&config.network, url.as_str(), &cancel).await;
        if (recovered_clock.is_some() || recovered_rest)
            && start.elapsed() < Duration::from_secs(1)
            && socket.as_ref().is_err_and(|error| error.early_close)
        {
            // 同一次恢复确认只给刚结束的传输失败一次机会，之后仍按原计划退避。
            log_market_phase(
                store,
                feed,
                "websocket-handshake-fast-retry",
                json!({"failedMs":start.elapsed().as_millis()}),
            );
            tokio::time::sleep(Duration::from_millis(200)).await;
            socket = network::connect_ws_outcome(&config.network, url.as_str(), &cancel).await;
        }
        let handshake_ms = start.elapsed().as_millis();
        log_market_phase(
            store,
            feed,
            if socket.is_ok() {
                "websocket-handshake-ready"
            } else {
                "websocket-handshake-failed"
            },
            json!({"handshakeMs":handshake_ms,"elapsedMs":connecting_at.elapsed().as_millis()}),
        );
        Ok::<_, String>((socket?, handshake_ms))
    };
    let watching_route = retry.route_missing;
    let ((source, anchor, mut catalog, mut pending_catalog), ((mut ws, handshake_ms), mut active)) = tokio::select! {
        biased;
        _=feed.cancel.cancelled()=>return Err("CANCELLED".into()),
        _=desired.changed()=>return Ok(()),
        _=retry.wait_for_route_recovery(network::has_default_route), if watching_route=>{
            log_market_phase(store, feed, "route-restored", json!({}));
            return Ok(());
        },
        result = async {
            let bootstrap = async {
                let clock = async {
                    let clock = calibrate_clock.await?;
                    log_market_phase(
                        store,
                        feed,
                        "quote-clock-ready",
                        json!({
                        "elapsedMs":connecting_at.elapsed().as_millis(),"reused":recovered_clock.is_some()}),
                    );
                    Ok::<_, String>(clock)
                };
                let ((source, anchor), catalog, pending_catalog) = if let Some(seed) = startup_catalog {
                    tokio::pin!(clock);
                    tokio::select! {
                        biased;
                        result = &mut load_catalog => (clock.await?, result?, false),
                        result = &mut clock => {
                            let time = result?;
                            let now = time.0.saturating_add(time.1.elapsed().as_millis() as u64);
                            if let Some(rows) = seed.into_current(feed.market, config, now) {
                                log_market_phase(store, feed, "quote-startup-catalog-ready",
                                    json!({"rows":rows.len(),"elapsedMs":connecting_at.elapsed().as_millis()}));
                                (time, rows, true)
                            } else {
                                (time, (&mut load_catalog).await?, false)
                            }
                        }
                    }
                } else {
                    let (time, catalog) = tokio::try_join!(clock, &mut load_catalog)?;
                    (time, catalog, false)
                };
                if !pending_catalog {
                    save_catalog(source, anchor, &catalog);
                }
                *feed.source_clock.lock().map_err(err)? = Some((source, anchor));
                feed.view_changed();
                log_market_phase(
                    store,
                    feed,
                    "quote-bootstrap-ready",
                    json!({"bootstrapMs":connecting_at.elapsed().as_millis(),"clockReused":recovered_clock.is_some()}),
                );
                Ok::<_, String>((source, anchor, catalog, pending_catalog))
            };
            if let Some(active) = early_streams {
                // 流连接即使先失败，仍让校时与目录完成，以便 REST 继续补历史。
                let (mut data, socket) = {
                    let opening = handshake(&active);
                    tokio::pin!(opening);
                    let (mut data, socket) = {
                        tokio::pin!(bootstrap);
                        tokio::select! {
                            biased;
                            socket = &mut opening => ((&mut bootstrap).await?, Some(socket)),
                            data = &mut bootstrap => (data?, None),
                        }
                    };
                    let socket = 'opening: {
                        if let Some(socket) = socket {
                            break 'opening socket;
                        }
                        if !validate_cold_streams
                            || endpoints.last_prices.is_none()
                            || feed.skip_startup_prices.load(Ordering::Relaxed)
                        {
                            break 'opening (&mut opening).await;
                        }
                        if data.3 {
                            // 近期目录只为实时流争取时间。等待握手时继续确认完整目录。
                            tokio::select! {
                                biased;
                                socket = &mut opening => break 'opening socket,
                                catalog = &mut load_catalog => {
                                    data.2 = catalog?;
                                    data.3 = false;
                                    save_catalog(data.0, data.1, &data.2);
                                }
                            }
                        }
                        let keys = supported(&data.2, &config.keys);
                        if !keys.iter().any(|key| key.price_kind == PriceKind::Last) {
                            break 'opening (&mut opening).await;
                        }
                        tokio::select! {
                            biased;
                            socket = &mut opening => socket,
                            rows = async {
                                tokio::time::sleep(COLD_PRICE_GRACE).await;
                                load_display_prices(store, &config.network, feed.market, endpoints.last_prices.as_deref()).await
                            } => {
                                if let Some(rows) = rows.filter(|_| *feed.desired.borrow() == *config) {
                                    let now = data.0 + data.1.elapsed().as_millis() as u64;
                                    let received = feed.origin.elapsed().as_millis() as u64;
                                    let seeded = feed.state.lock().map_err(err)?
                                        .seed_startup_prices(rows, &keys, now, received);
                                    if !seeded.is_empty() {
                                        feed.view_changed();
                                        log_market_phase(store, feed, "display-startup-prices", json!({
                                            "symbols":seeded,"elapsedMs":connecting_at.elapsed().as_millis()
                                        }));
                                    }
                                }
                                (&mut opening).await
                            }
                        }
                    };
                    (data, socket)
                };
                if validate_cold_streams {
                    let confirmed = supported(&data.2, &config.keys);
                    if confirmed.is_empty() {
                        return Err("DATA_UNAVAILABLE: 所需合约均不在可交易目录".into());
                    }
                    if socket.is_err() || confirmed != config.keys {
                        // 旧自选可能已退市。丢弃提前连接，按已验证目录重新订阅。
                        drop(socket);
                        if data.3 {
                            data.2 = (&mut load_catalog).await?;
                            data.3 = false;
                            save_catalog(data.0, data.1, &data.2);
                        }
                        let active = BTreeSet::new();
                        log_market_phase(
                            store,
                            feed,
                            "cold-display-stream-fallback",
                            json!({"confirmedKeys":confirmed.len(),"desiredKeys":config.keys.len()}),
                        );
                        return Ok((data, (handshake(&active).await?, active)));
                    }
                }
                return Ok::<_, String>((data, (socket?, active)));
            }
            let data = bootstrap.await?;
            let active = feed.connection_streams(&supported(&data.2, &config.keys))?;
            if active.is_empty() {
                return Err("DATA_UNAVAILABLE: 所需合约均不在可交易目录".into());
            }
            let socket = handshake(&active).await?;
            Ok((data, (socket, active)))
        } => result?,
    };
    let mut keys = supported(&catalog, &config.keys);
    let mut request = 0u64;
    let mut ack = None;
    if active.is_empty() {
        active = feed.connection_streams(&keys)?;
        if active.is_empty() {
            return Err("DATA_UNAVAILABLE: 所需合约均不在可交易目录".into());
        }
        request += 1;
        let subscribe = Message::Text(
            json!({"method":"SUBSCRIBE","params":active,"id":request})
                .to_string()
                .into(),
        );
        tokio::select! { biased;
            _=desired.changed()=>return Ok(()),
            sent=write_control(ws.send(subscribe))=>sent?,
        }
        ack = Some((request, Instant::now()));
    }
    let connected_at = Instant::now();
    let generation = {
        let _guard = feed.processing.lock().map_err(err)?;
        let generation = feed.generation.fetch_add(1, Ordering::SeqCst) + 1;
        let mut s = feed.state.lock().map_err(err)?;
        s.retain_quotes(&keys);
        if generation == 1 && s.startup_prices {
            // 同一次启动已验证的成交价延续到实时流，迟到的旧价仍由时间顺序过滤。
            for (_, quote) in s.quotes.values_mut() {
                quote.generation = generation;
            }
        }
        s.startup_prices = false;
        s.generation = generation;
        s.subscriptions = active.len();
        s.status = "connected".into();
        s.error = None;
        s.view_revision += 1;
        generation
    };
    feed.view_changed();
    feed.candles.updates.connection_changed();
    log_market_phase(
        store,
        feed,
        "websocket-connected",
        json!({"handshakeMs":handshake_ms,"readyMs":connecting_at.elapsed().as_millis()}),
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
    let mut marks = MarkWatch::default();
    if feed.alerts_only {
        marks.sync(&keys, last_frame);
    }
    let mut heartbeat = tokio::time::interval(Duration::from_secs(20));
    heartbeat.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    heartbeat.tick().await;
    let mut controls = tokio::time::interval(Duration::from_secs(1));
    controls.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    controls.tick().await;
    let trace_recovery_prices = feed.trace_recovery_prices.load(Ordering::Relaxed);
    let mut recovering_prices = generation > 1
        && !feed.alerts_only
        && endpoints.last_prices.is_some()
        && !feed.skip_recovery_prices.load(Ordering::Relaxed)
        && keys.iter().any(|key| key.price_kind == PriceKind::Last);
    let recovery_keys = recovering_prices.then(|| keys.clone());
    let load_recovery_prices = async move {
        let keys = recovery_keys?;
        tokio::time::sleep_until((connected_at + RECOVERY_PRICE_GRACE).into()).await;
        let needed = {
            let state = feed.state.lock().ok()?;
            keys.iter().any(|key| state.needs_recovery_price(key))
        };
        drop(keys);
        if !needed {
            return None;
        }
        load_display_prices(
            store,
            &config.network,
            feed.market,
            endpoints.last_prices.as_deref(),
        )
        .await
    };
    tokio::pin!(load_recovery_prices);
    loop {
        tokio::select! {biased;
            _=feed.cancel.cancelled()=>return Err("CANCELLED".into()),
            changed=desired.changed()=>{
                changed.map_err(err)?;
                let next=desired.borrow_and_update().clone();
                if next.network!=config.network||next.reconnect!=config.reconnect{return Ok(());}
                let next_keys=supported(&catalog, &next.keys);
                if keys!=next_keys {
                    feed.state.lock().map_err(err)?.retain_quotes(&next_keys);
                    last.retain(|key, _| next_keys.contains(key));
                    feed.view_changed();
                    keys=next_keys;
                    if feed.alerts_only { marks.sync(&keys, Instant::now()); }
                    skipped_stale.retain(|key,_|keys.contains(key));
                }
                if next.keys.is_empty(){return Ok(());}
            },
            result = &mut load_catalog, if pending_catalog => {
                catalog = result?;
                pending_catalog = false;
                save_catalog(source, anchor, &catalog);
                keys = supported(&catalog, &desired.borrow().keys);
                if feed.alerts_only { marks.sync(&keys, Instant::now()); }
                feed.state.lock().map_err(err)?.retain_quotes(&keys);
                last.retain(|key, _| keys.contains(key));
                feed.view_changed();
                feed.candles.updates.connection_changed();
                if keys.is_empty() {
                    return Err("DATA_UNAVAILABLE: 所需合约均不在可交易目录".into());
                }
            },
            rows = &mut load_recovery_prices, if recovering_prices => {
                recovering_prices = false;
                if let Some(rows) = rows {
                    // REST 只更新展示快照。警报队列和首次实时成交仍由 WebSocket 驱动。
                    let mono = feed.origin.elapsed().as_millis() as u64;
                    let source_now = source + anchor.elapsed().as_millis() as u64;
                    let seeded = feed.state.lock().map_err(err)?
                        .seed_recovery_prices(rows, &keys, source_now, mono);
                    if !seeded.is_empty() {
                        if trace_recovery_prices {
                            log_market_phase(store, feed, "display-recovery-prices", json!({
                                "symbols": seeded, "sinceWebSocketMs": connected_at.elapsed().as_millis()
                            }));
                        }
                        feed.view_changed();
                    }
                }
            },
            _=controls.tick()=>{
                marks.check(Instant::now())?;
                let target=feed.connection_streams(&keys)?;
                if ack.as_ref().is_some_and(|(_,at)|at.elapsed()>Duration::from_secs(10)){return Err("SUBSCRIBE_TIMEOUT: 订阅确认超时".into());}
                if ack.is_none() && target != active {
                    let removed = active.difference(&target).cloned().collect::<Vec<_>>();
                    let (method, params) = if removed.is_empty() {
                        ("SUBSCRIBE", target.difference(&active).cloned().collect::<Vec<_>>())
                    } else {
                        ("UNSUBSCRIBE", removed)
                    };
                    request += 1;
                    let message = json!({"method":method,"params":params,"id":request});
                    write_control(ws.send(Message::Text(message.to_string().into()))).await?;
                    ack = Some((request, Instant::now()));
                    if method == "UNSUBSCRIBE" {
                        for param in params { active.remove(&param); }
                    } else {
                        active.extend(params);
                    }
                    feed.state.lock().map_err(err)?.subscriptions = active.len();
                }
            },
            _=heartbeat.tick()=>{
                if last_frame.elapsed()>Duration::from_secs(60){return Err("HEARTBEAT_TIMEOUT: 60秒未收到任何数据或心跳".into());}
                // 定期校正源时钟并轮换连接，寿命远短于官方24小时上限。
                if anchor.elapsed()>CATALOG_MAX_AGE {
                    feed.state.lock().map_err(err)?.catalog_sample = None;
                    return Ok(());
                }
                write_control(ws.send(Message::Ping(Vec::new().into()))).await?;
            },
            frame=ws.next()=>{let frame=frame.ok_or("DISCONNECTED: 行情连接结束")?.map_err(err)?;last_frame=Instant::now();match frame {
                Message::Ping(_) => write_control(ws.flush()).await?,
                Message::Close(_) => return Err("DISCONNECTED: 服务端关闭连接".into()),
                Message::Text(text)=>{
                    let wire = WireFrame::read(&text)?;
                    if let Some(id) = wire.subscription_reply()? {
                        if ack.as_ref().is_some_and(|(pending, _)| Some(*pending) == id.number()) {
                            ack = None;
                        }
                        continue;
                    }
                    let data = wire.fields(&text)?;
                    let mono=feed.origin.elapsed().as_millis() as u64;let source_now=source+anchor.elapsed().as_millis() as u64;
                    if wire.data.0.is_some() && data.event.text().as_deref() == Some("kline") {
                        if let Some(stream) = wire.stream.text() {
                            let payload = serde_json::from_str(wire.payload(&text)).map_err(err)?;
                            feed.candles.record_data(&stream, &payload, generation, source_now);
                        }
                        continue;
                    }
                    match parse_frame_with(
                        &wire,
                        &data,
                        &keys,
                        feed.market,
                        |symbol| find_sorted_contract(&catalog, symbol),
                        |raw, amount| (raw.to_owned(), amount),
                    )? {
                        Some(Parsed::Session{event,mut value})=>{
                            value["generation"]=json!(generation);
                            let mut state = feed.state.lock().map_err(err)?;
                            state.sessions.insert(event,value);
                            state.view_revision += 1;
                            drop(state);
                            feed.view_changed();
                        },
                        Some(Parsed::ContractUpdate{symbol,status})=>{
                            if pending_catalog && find_sorted_contract(&catalog, &symbol).is_none() {
                                continue;
                            }
                            if find_sorted_contract(&catalog,&symbol).is_none_or(|c|c.status!=status) {
                                feed.state.lock().map_err(err)?.catalog_sample = None;
                                return Ok(());
                            }
                        },
                        Some(Parsed::Ticker{symbol,value}) if !feed.alerts_only=>{
                            let mut state = feed.state.lock().map_err(err)?;
                            if state.tickers.get(&symbol).is_none_or(|(_, previous)| *previous != value) {
                                state.ticker_revision += 1;
                                let revision = state.ticker_revision;
                                state.tickers.insert(symbol, (revision, value));
                                drop(state);
                                feed.view_changed();
                            }
                        },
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
                            if feed.alerts_only && key.price_kind == PriceKind::Mark {
                                marks.received(&key,last_frame);
                            }
                            let recent=previous.filter(|p|mono.saturating_sub(p.received)<=10_000);
                            let first_for_key=previous.is_none();
                            let recovered=recent.is_none();
                            let direction=recent.map(|p|amount.cmp(&p.amount) as i8);
                            last.insert(key.clone(),LastQuote{time,raw_price:price.clone(),amount,trade_id,received:mono});ordinal+=1;
                            if let Some(tx)=tx {
                                let input=Input{trade_id,skipped_stale:skipped_stale.remove(&key),observation:Observation{key:key.clone(),price:price.clone(),source_utc_ms:time,received_mono_ms:mono,generation,ordinal,recovered,valid:true},context:Context{clock:Clock{utc_ms:now_ms(),mono_ms:mono},generation,source_now_utc_ms:source_now}};
                                if tx.try_send(input).is_err(){feed.state.lock().map_err(err)?.queue_overflows+=1;return Err("QUEUE_OVERFLOW: 警报输入队列已满，停止该代次并恢复".into());}
                            }
                            if ordinal==1 {
                                *retry=RetryBackoff::default();
                                feed.rest_recovery.reset();
                                log_market_phase(store, feed, "first-usable-quote", json!({"firstQuoteMs":connected_at.elapsed().as_millis()}));
                            }
                            if trace_recovery_prices && first_for_key {
                                log_market_phase(store, feed, "first-stream-price", json!({
                                    "symbol":key.symbol,"kind":key.price_kind,"sinceWebSocketMs":connected_at.elapsed().as_millis()
                                }));
                            }
                            let displayed = feed.state.lock().map_err(err)?.record_quote(
                                Quote{key,price,source_utc_ms:time,generation,quality:"fresh".into(),direction,received:mono},
                                source_now,
                            );
                            if displayed && !feed.alerts_only { feed.view_changed(); }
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
    async fn blocked_control_write_returns_to_connection_recovery() {
        write_control(async { Ok(()) }).await.unwrap();
        assert!(write_control(std::future::pending())
            .await
            .unwrap_err()
            .starts_with("CONTROL_TIMEOUT:"));
    }

    #[test]
    fn alert_mark_silence_is_per_contract_even_when_other_streams_are_active() {
        let btc = MarketKey::binance("BTCUSDT", PriceKind::Mark);
        let eth = MarketKey::binance("ETHUSDT", PriceKind::Mark);
        let trade = MarketKey::binance("SOLUSDT", PriceKind::Last);
        let mut keys = HashSet::from([btc.clone(), trade.clone()]);
        let start = Instant::now();
        let at = |s| start + Duration::from_secs(s);
        let mut watch = MarkWatch::default();
        watch.sync(&keys, start);
        keys.insert(eth.clone());
        watch.sync(&keys, at(25));
        watch.received(&eth, at(29));
        watch.received(&trade, at(29));
        assert!(watch.check(at(30) - Duration::from_millis(1)).is_ok());
        assert!(watch
            .check(at(30))
            .unwrap_err()
            .starts_with("MARK_PRICE_TIMEOUT:"));
        keys.remove(&btc);
        watch.sync(&keys, at(30));
        assert!(watch.check(at(30)).is_ok());
        assert!(watch.check(at(59)).is_err());
        keys.remove(&eth);
        watch.sync(&keys, at(60));
        assert!(watch.last_valid.is_empty());
        assert!(watch.check(at(86_400)).is_ok());
    }

    #[test]
    fn mark_watch_is_bounded_and_rearms_after_unsubscribe_and_resume() {
        let key = MarketKey::binance("BTCUSDT", PriceKind::Mark);
        let keys = HashSet::from([key.clone()]);
        let mut watch = MarkWatch::default();
        let start = Instant::now();
        for second in 0..86_400 {
            let now = start + Duration::from_secs(second);
            if second % 600 == 0 {
                watch.sync(&HashSet::new(), now);
                watch.sync(&keys, now);
            }
            watch.check(now).unwrap();
            watch.received(&key, now);
        }
        assert_eq!(watch.last_valid.len(), 1);
        let awake = start + Duration::from_secs(90_000);
        assert!(watch.check(awake).is_err());
        let mut new_generation = MarkWatch::default();
        new_generation.sync(&keys, awake);
        assert!(new_generation.check(awake).is_ok());
    }

    #[test]
    fn recovery_prices_seed_only_missing_current_display_keys() {
        let source = 100_000;
        let key = |symbol, kind| MarketKey::binance(symbol, kind);
        let last = |symbol| key(symbol, PriceKind::Last);
        let btc = last("BTCUSDT");
        let eth = last("ETHUSDT");
        let keys = HashSet::from([
            btc.clone(),
            eth.clone(),
            last("SOLUSDT"),
            last("BNBUSDT"),
            last("DOGEUSDT"),
            key("XRPUSDT", PriceKind::Mark),
        ]);
        let quote = |key, time, generation| Quote {
            key,
            price: "9.75".into(),
            source_utc_ms: time,
            generation,
            quality: "fresh".into(),
            direction: None,
            received: 20,
        };
        let row = |symbol: &str, price: &str, time| DisplayPrice {
            symbol: symbol.into(),
            price: price.into(),
            time,
        };
        let mut state = Snapshot {
            generation: 2,
            status: "connected".into(),
            ..Default::default()
        };
        state.record_quote(quote(btc.clone(), source - 500, 2), source);
        state.record_quote(quote(eth.clone(), source - 700, 1), source);
        assert_eq!(
            state.seed_recovery_prices(
                vec![
                    row("BTCUSDT", "10", source),
                    row("ETHUSDT", "10", source - 701),
                    row("ETHUSDT", "10.25", source - 100),
                    row("SOLUSDT", "10", source - 10_001),
                    row("BNBUSDT", "10", source + 5_001),
                    row("DOGEUSDT", "0", source),
                    row("XRPUSDT", "10", source),
                    row("LTCUSDT", "10", source),
                ],
                &keys,
                source,
                30
            ),
            ["ETHUSDT"]
        );
        assert_eq!(state.quotes.len(), 2);
        assert_eq!(state.quotes[&btc].1.price, "9.75");
        assert_eq!(state.quotes[&eth].1.price, "10.25");
        assert_eq!(state.quotes[&eth].1.generation, 2);
        assert!(!state.record_quote(quote(eth.clone(), source - 101, 2), source));
        assert_eq!(state.quotes[&eth].1.price, "10.25");
        assert!(state.record_quote(quote(eth.clone(), source - 99, 2), source));
        assert_eq!(state.quotes[&eth].1.price, "9.75");
    }

    #[test]
    fn native_frame_uses_the_same_freshness_as_the_web_snapshot() {
        let (feed, _) = Feed::for_display(NetworkConfig::Direct, "usd_m");
        let trade_time = 1_000_000;
        let key = MarketKey::binance("BTCUSDT", PriceKind::Last);
        {
            let mut state = feed.state.lock().unwrap();
            state.status = "connected".into();
            state.generation = 1;
            state.record_quote(
                Quote {
                    key: key.clone(),
                    price: "100".into(),
                    generation: 1,
                    source_utc_ms: trade_time,
                    quality: "fresh".into(),
                    direction: None,
                    received: 0,
                },
                trade_time,
            );
        }
        for (age, expected) in [(7_000, "fresh"), (10_001, "stale")] {
            *feed.source_clock.lock().unwrap() = Some((trade_time + age, Instant::now()));
            assert_eq!(feed.snapshot().unwrap()["quotes"][0]["quality"], expected);
            assert_eq!(
                feed.frame_quote(&key).unwrap().1.unwrap().2,
                expected == "fresh"
            );
        }
    }

    #[test]
    fn view_marks_ignore_unrelated_trades_and_change_when_the_quote_expires() {
        let (feed, _) = Feed::for_display(NetworkConfig::Direct, "usd_m");
        let source = 1_700_000_000_000;
        *feed.source_clock.lock().unwrap() = Some((source, Instant::now()));
        let key = MarketKey::binance("BTCUSDT", PriceKind::Last);
        let make_quote = |key| Quote {
            key,
            price: "100".into(),
            source_utc_ms: source,
            generation: 1,
            quality: "fresh".into(),
            direction: None,
            received: 0,
        };
        {
            let mut state = feed.state.lock().unwrap();
            state.status = "connected".into();
            state.generation = 1;
            state.record_quote(make_quote(key.clone()), source);
        }
        let keys = HashSet::from([key]);
        let (fresh, _) = feed.view_mark(&keys).unwrap();
        feed.state.lock().unwrap().record_quote(
            make_quote(MarketKey::binance("ETHUSDT", PriceKind::Last)),
            source,
        );
        assert!(fresh == feed.view_mark(&keys).unwrap().0);
        *feed.source_clock.lock().unwrap() = Some((source + 9_500, Instant::now()));
        let (before_expiry, wait) = feed.view_mark(&keys).unwrap();
        assert!(before_expiry == fresh);
        assert!(wait <= Duration::from_millis(501));
        *feed.source_clock.lock().unwrap() = Some((source + 10_001, Instant::now()));
        assert!(fresh != feed.view_mark(&keys).unwrap().0);
        assert_eq!(
            feed.snapshot_for(&keys).unwrap()["quotes"][0]["quality"],
            "stale"
        );
    }

    #[tokio::test]
    async fn history_transport_wakes_each_outage_at_most_once() {
        use futures_util::FutureExt;
        let rest = RestRecovery::default();
        rest.observe(true);
        assert!(rest.wait().now_or_never().is_none());
        rest.observe(false);
        assert!(rest.wait().now_or_never().is_none());
        rest.observe(true);
        assert!(rest.wait().now_or_never().is_some());
        rest.observe(false);
        rest.observe(true);
        assert!(rest.wait().now_or_never().is_none());
        rest.reset();
        rest.observe(false);
        rest.observe(true);
        assert!(rest.wait().now_or_never().is_some());
    }

    #[tokio::test]
    async fn recovery_clock_retries_a_stalled_body_and_reuses_a_slow_sample() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};

        let (mut endpoints, servers, _) = local_endpoints(false, false).await;
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        endpoints.time = format!("http://{}/time", listener.local_addr().unwrap());
        let requests = Arc::new(AtomicU64::new(0));
        let observed = requests.clone();
        let clock_server = tokio::spawn(async move {
            loop {
                let (mut stream, _) = listener.accept().await.unwrap();
                let mut request = Vec::new();
                while !request.ends_with(b"\r\n\r\n") {
                    request.push(stream.read_u8().await.unwrap());
                }
                let body = json!({"serverTime":now_ms()}).to_string();
                let response = format!(
                    "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
                if observed.fetch_add(1, Ordering::SeqCst) == 0 {
                    // 首次只发响应头。正文超时属于传输失败，下一次探测应按原节拍继续。
                    let (headers, _) = response.split_once("\r\n\r\n").unwrap();
                    stream
                        .write_all(format!("{headers}\r\n\r\n").as_bytes())
                        .await
                        .unwrap();
                    tokio::spawn(async move {
                        let _ = stream.read_u8().await;
                    });
                    continue;
                }
                // 新连接耗时超过旧的两秒超时，但仍可提供有效的校时样本。
                tokio::time::sleep(Duration::from_millis(2_400)).await;
                stream.write_all(response.as_bytes()).await.unwrap();
            }
        });
        let (feed, mut desired) = Feed::for_display(NetworkConfig::Direct, "usd_m");
        feed.desired.send_modify(|desired| {
            desired
                .keys
                .insert(MarketKey::binance("BTCUSDT", PriceKind::Mark));
        });
        let config = desired.borrow_and_update().clone();
        assert!(!feed.rest_recovery.awaiting_clock());
        feed.rest_recovery.observe(false);
        assert!(!feed.rest_recovery.awaiting_clock());
        feed.rest_recovery.clock_failed();
        let sample = tokio::time::timeout(
            Duration::from_secs(11),
            wait_for_exchange_clock(&feed, &config, &endpoints, None),
        )
        .await
        .unwrap();
        assert_eq!(requests.load(Ordering::SeqCst), 2);
        assert!(!feed.rest_recovery.awaiting_clock());
        assert!(!feed.rest_recovery.clock_confirmed());
        let mut retry = RetryBackoff {
            recovered_clock: Some(RecoveredClock {
                network: config.network.clone(),
                reconnect: config.reconnect,
                sample,
            }),
            ..RetryBackoff::default()
        };
        let observe_quotes = async {
            let result = tokio::time::timeout(Duration::from_secs(3), async {
                while feed.fresh_mark_count().unwrap() == 0 {
                    tokio::time::sleep(Duration::from_millis(15)).await;
                }
            })
            .await;
            feed.cancel.cancel();
            result
        };
        let (_, quotes) = tokio::join!(
            connection(
                &feed,
                &mut desired,
                &config,
                None,
                &endpoints,
                None,
                &mut retry
            ),
            observe_quotes,
        );
        quotes.expect("复用刚确认的校时样本后应收到新鲜报价");
        assert_eq!(requests.load(Ordering::SeqCst), 2);
        assert!(retry.recovered_clock.is_none());
        clock_server.abort();
        for server in servers {
            server.abort();
        }
    }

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
        let catalog = parse_market_catalog(data.to_string().as_bytes(), "spot").unwrap();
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
            matches!(parse_market_frame(&frame.to_string(),&catalog,&desired,"spot").unwrap(),Some(Parsed::Price {key:observed,time:1090,trade_id:Some(7),..}) if observed==key)
        );
        assert!(parse_frame(&frame.to_string(), &catalog, &desired).is_err());
        let mut wrong = frame.clone();
        wrong["data"]["st"] = json!(1);
        assert!(parse_market_frame(&wrong.to_string(), &catalog, &desired, "spot").is_err());
        let mut wrong = frame;
        wrong["stream"] = json!("ethusdt@aggTrade");
        assert!(parse_market_frame(&wrong.to_string(), &catalog, &desired, "spot").is_err());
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
        local_endpoints_with_gates(burst, stale_prefix, None, None).await
    }

    async fn local_endpoints_with_gates(
        burst: bool,
        stale_prefix: bool,
        gate: Option<Arc<Notify>>,
        stream_gate: Option<Arc<Notify>>,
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
                let gate = gate.clone();
                tokio::spawn(async move {
                    let mut buf = [0; 2048];
                    let n = stream.read(&mut buf).await.unwrap();
                    let request = String::from_utf8_lossy(&buf[..n]);
                    let body = if request.contains("/time") {
                        json!({"serverTime":now_ms()})
                    } else if request.starts_with("GET /lastPrice ") {
                        json!([
                            {"symbol":"BTCUSDT","price":"125","time":now_ms()},
                            {"symbol":"ETHUSDT","price":"123.45","time":now_ms()}
                        ])
                    } else {
                        counted.fetch_add(1, Ordering::SeqCst);
                        let symbols: &[&str] = if let Some(gate) = gate {
                            gate.notified().await;
                            &["ETHUSDT"]
                        } else {
                            &["BTCUSDT", "ETHUSDT"]
                        };
                        let rows = symbols.iter().map(|s| json!({
                            "symbol":s,"baseAsset":s,"quoteAsset":"USDT","contractType":"PERPETUAL",
                            "status":"TRADING","filters":[{"filterType":"PRICE_FILTER","tickSize":"0.1"}],
                        })).collect::<Vec<_>>();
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
                let gate = stream_gate.clone();
                tokio::spawn(async move {
                    if let Some(gate) = gate {
                        gate.notified().await;
                    }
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
                last_prices: None,
            },
            vec![http_task, ws_task],
            catalog_requests,
        )
    }

    #[tokio::test]
    async fn verified_restart_directory_can_display_early_and_yields_to_the_live_directory() {
        let store = Arc::new(
            crate::store::Store::open(
                std::env::temp_dir()
                    .join(format!("souldesk-startup-catalog-{}", uuid::Uuid::new_v4())),
            )
            .unwrap(),
        );
        let (feed, desired) = Feed::for_display(NetworkConfig::Direct, "usd_m");
        let key = MarketKey::binance("BTCUSDT", PriceKind::Mark);
        feed.desired.send_modify(|config| {
            config.keys.insert(key);
        });
        let config = desired.borrow().clone();
        let verified_at = now_ms();
        StartupCatalog::save(&store, "usd_m", &config, verified_at, &catalog()).unwrap();
        let load = || StartupCatalog::load(&store, "usd_m").unwrap();
        assert!(load()
            .into_current("usd_m", &config, verified_at - 1)
            .is_none());
        assert!(load()
            .into_current(
                "usd_m",
                &config,
                verified_at + STARTUP_CATALOG_AGE.as_millis() as u64
            )
            .is_none());
        let mut switched = config.clone();
        switched.network = NetworkConfig::Http {
            host: "localhost".into(),
            port: 8080,
        };
        assert!(load()
            .into_current("usd_m", &switched, verified_at)
            .is_none());

        let gate = Arc::new(Notify::new());
        let (endpoints, servers, _) =
            local_endpoints_with_gates(false, false, Some(gate.clone()), None).await;
        let running = tokio::spawn(run_endpoints(
            feed.clone(),
            desired,
            None,
            endpoints,
            Some(store.clone()),
        ));
        tokio::time::timeout(Duration::from_secs(3), async {
            loop {
                let snapshot = feed.snapshot().unwrap();
                if snapshot["quotes"][0]["quality"] == "fresh" {
                    assert!(snapshot["catalog"].as_array().unwrap().is_empty());
                    break;
                }
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .unwrap();
        gate.notify_one();
        tokio::time::timeout(Duration::from_secs(3), async {
            loop {
                let snapshot = feed.snapshot().unwrap();
                if snapshot["catalog"][0]["symbol"] == "ETHUSDT"
                    && snapshot["quotes"].as_array().unwrap().is_empty()
                    && StartupCatalog::load(&store, "usd_m").is_none()
                {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .unwrap();
        feed.cancel.cancel();
        running.await.unwrap();
        for server in servers {
            server.abort();
        }
    }

    #[tokio::test]
    async fn confirmed_recovery_allows_one_retry_after_an_incomplete_upgrade() {
        verify_recovery_handshake_retry(true).await;
        verify_recovery_handshake_retry(false).await;
    }

    async fn verify_recovery_handshake_retry(recovered_with_clock: bool) {
        let (mut endpoints, servers, _) = local_endpoints(false, false).await;
        let target_port = url::Url::parse(&endpoints.ws).unwrap().port().unwrap();
        let relay = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        endpoints.ws = format!(
            "ws://127.0.0.1:{}/stream",
            relay.local_addr().unwrap().port()
        );
        let attempts = Arc::new(AtomicU64::new(0));
        let counted = attempts.clone();
        let pipe = tokio::spawn(async move {
            use tokio::io::AsyncReadExt;
            let (mut failed, _) = relay.accept().await.unwrap();
            counted.fetch_add(1, Ordering::Relaxed);
            let mut upgrade = [0; 2048];
            assert!(failed.read(&mut upgrade).await.unwrap() > 0);
            drop(failed);
            let (mut client, _) = relay.accept().await.unwrap();
            counted.fetch_add(1, Ordering::Relaxed);
            let mut upstream = tokio::net::TcpStream::connect(("127.0.0.1", target_port))
                .await
                .unwrap();
            let _ = tokio::io::copy_bidirectional(&mut client, &mut upstream).await;
        });
        let (feed, mut desired) = Feed::for_display(NetworkConfig::Direct, "usd_m");
        feed.desired.send_modify(|config| {
            config
                .keys
                .insert(MarketKey::binance("BTCUSDT", PriceKind::Mark));
        });
        let config = desired.borrow_and_update().clone();
        let mut retry = RetryBackoff {
            failures: 5,
            recovered_rest: !recovered_with_clock,
            recovered_clock: recovered_with_clock.then(|| RecoveredClock {
                network: config.network.clone(),
                reconnect: config.reconnect,
                sample: (now_ms(), Instant::now()),
            }),
            ..RetryBackoff::default()
        };
        let observed = async {
            loop {
                if feed.snapshot().unwrap()["quotes"][0]["quality"] == "fresh" {
                    assert_eq!(attempts.load(Ordering::Relaxed), 2);
                    feed.cancel.cancel();
                    break;
                }
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        };
        let (result, ()) = tokio::time::timeout(Duration::from_secs(4), async {
            tokio::join!(
                connection(
                    &feed,
                    &mut desired,
                    &config,
                    None,
                    &endpoints,
                    None,
                    &mut retry
                ),
                observed,
            )
        })
        .await
        .unwrap();
        assert_eq!(result.unwrap_err(), "CANCELLED");
        pipe.abort();
        for server in servers {
            server.abort();
        }
    }

    #[tokio::test]
    async fn idle_market_loads_one_directory_only_after_a_query() {
        let (endpoints, servers, catalog_requests) = local_endpoints(false, false).await;
        let (feed, desired) = Feed::for_display(NetworkConfig::Direct, "usd_m");
        let runner = tokio::spawn(run_endpoints(feed.clone(), desired, None, endpoints, None));
        tokio::time::timeout(Duration::from_secs(2), async {
            while feed.health().unwrap()["status"] != "idle" {
                tokio::task::yield_now().await;
            }
        })
        .await
        .unwrap();
        assert_eq!(catalog_requests.load(Ordering::SeqCst), 0);
        feed.request_catalog();
        feed.request_catalog();
        tokio::time::timeout(Duration::from_secs(2), async {
            while feed.state.lock().unwrap().catalog.is_empty()
                || feed.catalog_requested.load(Ordering::Acquire)
            {
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        })
        .await
        .unwrap();
        feed.request_catalog();
        assert_eq!(catalog_requests.load(Ordering::SeqCst), 1);
        assert!(!feed.catalog_requested.load(Ordering::Acquire));
        assert!(feed.source_now().is_none());
        feed.cancel.cancel();
        runner.await.unwrap();
        for server in servers {
            server.abort();
        }
    }

    #[tokio::test]
    async fn failed_early_handshake_keeps_the_validated_clock_and_directory() {
        let (mut endpoints, servers, _) = local_endpoints(false, false).await;
        // HTTP 夹具能提供校时与目录，但会用普通 HTTP 响应拒绝 WebSocket 升级。
        endpoints.ws = endpoints.time.replacen("http://", "ws://", 1);
        let (feed, mut desired) = Feed::for_display(NetworkConfig::Direct, "usd_m");
        feed.desired.send_modify(|state| {
            state
                .keys
                .insert(MarketKey::binance("BTCUSDT", PriceKind::Last));
        });
        let config = desired.borrow_and_update().clone();
        let mut retry = RetryBackoff::default();
        let result = connection(
            &feed,
            &mut desired,
            &config,
            None,
            &endpoints,
            None,
            &mut retry,
        )
        .await;
        assert!(result.is_err());
        assert!(feed.source_now().is_some());
        assert!(find_sorted_contract(&feed.state.lock().unwrap().catalog, "BTCUSDT").is_some());
        assert_eq!(feed.generation.load(Ordering::Relaxed), 0);
        assert_ne!(feed.snapshot().unwrap()["status"], "connected");
        for task in servers {
            task.abort();
        }
    }

    #[tokio::test]
    async fn alert_mark_stream_reconnects_when_websocket_only_replies_to_pings() {
        // 既有本地服务在初始两笔报价后只应答订阅与心跳，连接本身保持存活。
        let (endpoints, servers, _) = local_endpoints(false, true).await;
        let (feed, desired, tx, mut inputs) = Feed::for_alerts(NetworkConfig::Direct, "usd_m");
        let key = MarketKey::binance("BTCUSDT", PriceKind::Mark);
        feed.desired.send_modify(|d| d.keys = HashSet::from([key]));
        let runner = tokio::spawn(run_endpoints(
            feed.clone(),
            desired,
            Some(tx),
            endpoints,
            None,
        ));
        let first = tokio::time::timeout(Duration::from_secs(5), inputs.recv())
            .await
            .unwrap()
            .unwrap();
        let next =
            tokio::time::timeout(MARK_SILENCE_LIMIT + Duration::from_secs(10), inputs.recv()).await;
        feed.cancel.cancel();
        runner.await.unwrap();
        for server in servers {
            server.abort();
        }
        let resumed = next.unwrap().unwrap();
        assert!(resumed.observation.generation > first.observation.generation);
        assert!(resumed.observation.recovered);
        assert_eq!(resumed.observation.price, "100");
        assert!(resumed.skipped_stale.is_some());
        assert!(
            resumed
                .observation
                .received_mono_ms
                .saturating_sub(first.observation.received_mono_ms)
                >= 30_000
        );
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
        assert!(Arc::ptr_eq(
            &state.catalog,
            &state.reusable_catalog(&config, now).unwrap(),
        ));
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
            ..RetryBackoff::default()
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
    async fn recent_directory_does_not_pause_confirmation_or_seed_removed_contracts() {
        let store = Arc::new(
            crate::store::Store::open(
                std::env::temp_dir()
                    .join(format!("souldesk-startup-confirm-{}", uuid::Uuid::new_v4())),
            )
            .unwrap(),
        );
        let (feed, desired) = Feed::for_display(NetworkConfig::Direct, "usd_m");
        let btc = MarketKey::binance("BTCUSDT", PriceKind::Last);
        let eth = MarketKey::binance("ETHUSDT", PriceKind::Last);
        feed.desired
            .send_modify(|config| config.keys = HashSet::from([btc.clone(), eth.clone()]));
        let mut verified = catalog();
        verified.push(Contract {
            symbol: "ETHUSDT".into(),
            base_asset: "ETH".into(),
            ..verified[0].clone()
        });
        StartupCatalog::save(&store, "usd_m", &desired.borrow(), now_ms(), &verified).unwrap();

        let directory_gate = Arc::new(Notify::new());
        let (mut endpoints, servers, _) = local_endpoints_with_gates(
            false,
            false,
            Some(directory_gate.clone()),
            Some(Arc::new(Notify::new())),
        )
        .await;
        endpoints.last_prices = Some(endpoints.time.replace("/time", "/lastPrice"));
        let mut updates = feed.view_updates.subscribe();
        let run = tokio::spawn(run_endpoints(
            feed.clone(),
            desired,
            None,
            endpoints,
            Some(store),
        ));
        tokio::time::timeout(Duration::from_secs(3), async {
            while feed.source_now().is_none() {
                updates.changed().await.unwrap();
            }
        })
        .await
        .unwrap();
        assert!(feed.snapshot().unwrap()["catalog"]
            .as_array()
            .unwrap()
            .is_empty());
        assert!(feed.snapshot().unwrap()["quotes"]
            .as_array()
            .unwrap()
            .is_empty());

        directory_gate.notify_one();
        tokio::time::timeout(Duration::from_secs(3), async {
            while !feed
                .frame_quote(&eth)
                .unwrap()
                .1
                .is_some_and(|(_, _, fresh)| fresh)
            {
                updates.changed().await.unwrap();
            }
        })
        .await
        .unwrap();
        assert_eq!(feed.health().unwrap()["status"], "connecting");
        assert_eq!(feed.snapshot().unwrap()["catalog"][0]["symbol"], "ETHUSDT");
        assert!(feed.frame_quote(&btc).unwrap().1.is_none());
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
    async fn startup_snapshot_bridges_a_pending_socket_and_stays_out_of_alerts() {
        let gate = Arc::new(Notify::new());
        let (mut endpoints, servers, _) =
            local_endpoints_with_gates(false, false, None, Some(gate.clone())).await;
        endpoints.last_prices = Some(endpoints.time.replace("/time", "/lastPrice"));
        let (feed, desired, tx, mut input) = Feed::new(NetworkConfig::Direct);
        let eth = MarketKey::binance("ETHUSDT", PriceKind::Last);
        feed.desired.send_modify(|config| {
            config.keys =
                HashSet::from([MarketKey::binance("BTCUSDT", PriceKind::Mark), eth.clone()]);
        });
        let mut updates = feed.view_updates.subscribe();
        let run = tokio::spawn(run_endpoints(
            feed.clone(),
            desired,
            Some(tx),
            endpoints,
            None,
        ));
        let startup = tokio::time::timeout(Duration::from_secs(3), async {
            loop {
                let (generation, quote) = feed.frame_quote(&eth).unwrap();
                if let Some((price, time, true)) = quote {
                    assert_eq!(generation, None);
                    assert_eq!(feed.health().unwrap()["status"], "connecting");
                    assert_eq!(price, "123.45");
                    break time;
                }
                updates.changed().await.unwrap();
            }
        })
        .await
        .unwrap();
        assert!(matches!(
            input.try_recv(),
            Err(mpsc::error::TryRecvError::Empty)
        ));

        gate.notify_one();
        let first = tokio::time::timeout(Duration::from_secs(3), input.recv())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(first.observation.key.price_kind, PriceKind::Mark);
        assert_eq!(
            feed.frame_quote(&eth).unwrap(),
            (
                Some(first.observation.generation),
                Some(("123.45".into(), startup, true))
            )
        );
        feed.invalidate();
        assert!(!feed.frame_quote(&eth).unwrap().1.unwrap().2);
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
    async fn reconnect_snapshot_reaches_shared_display_without_entering_alert_queue() {
        let (mut endpoints, servers, _) = local_endpoints(false, false).await;
        endpoints.last_prices = Some(endpoints.time.replace("/time", "/lastPrice"));
        let (feed, desired, tx, mut input) = Feed::new(NetworkConfig::Direct);
        let eth = MarketKey::binance("ETHUSDT", PriceKind::Last);
        feed.desired.send_modify(|config| {
            config.keys =
                HashSet::from([MarketKey::binance("BTCUSDT", PriceKind::Mark), eth.clone()]);
        });
        let mut updates = feed.view_updates.subscribe();
        let run = tokio::spawn(run_endpoints(
            feed.clone(),
            desired,
            Some(tx),
            endpoints,
            None,
        ));
        let initial = tokio::time::timeout(Duration::from_secs(3), input.recv())
            .await
            .unwrap()
            .unwrap();
        assert!(!feed.state.lock().unwrap().quotes.contains_key(&eth));
        feed.desired.send_modify(|config| config.reconnect += 1);
        let resumed = tokio::time::timeout(Duration::from_secs(3), input.recv())
            .await
            .unwrap()
            .unwrap();
        assert!(resumed.observation.generation > initial.observation.generation);
        tokio::time::timeout(Duration::from_secs(3), async {
            loop {
                {
                    let state = feed.state.lock().unwrap();
                    if let Some((_, quote)) = state.quotes.get(&eth) {
                        assert_eq!(quote.price, "123.45");
                        assert_eq!(quote.generation, resumed.observation.generation);
                        break;
                    }
                }
                updates.changed().await.unwrap();
            }
        })
        .await
        .unwrap();
        assert!(matches!(
            input.try_recv(),
            Err(mpsc::error::TryRecvError::Empty)
        ));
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
    async fn cold_display_handshake_retries_without_unconfirmed_symbols() {
        let (endpoints, servers, _) = local_endpoints(false, false).await;
        let store = Arc::new(
            crate::store::Store::open(
                std::env::temp_dir().join(format!("souldesk-market-cold-{}", uuid::Uuid::new_v4())),
            )
            .unwrap(),
        );
        let (feed, desired) = Feed::for_display(NetworkConfig::Direct, "usd_m");
        feed.desired.send_modify(|config| {
            config.keys = HashSet::from([
                MarketKey::binance("BTCUSDT", PriceKind::Mark),
                MarketKey::binance("UNKNOWNUSDT", PriceKind::Mark),
            ]);
        });
        let runner = tokio::spawn(run_endpoints(
            feed.clone(),
            desired,
            None,
            endpoints,
            Some(store.clone()),
        ));
        let snapshot = tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                let snapshot = feed.snapshot().unwrap();
                if snapshot["quotes"][0]["quality"] == "fresh" {
                    break snapshot;
                }
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .unwrap();
        feed.cancel.cancel();
        runner.await.unwrap();
        for task in servers {
            task.abort();
        }
        assert_eq!(snapshot["generation"], 1);
        assert_eq!(snapshot["quotes"].as_array().unwrap().len(), 1);
        assert_eq!(snapshot["quotes"][0]["key"]["symbol"], "BTCUSDT");
        let phases = std::fs::read_to_string(store.root.join("logs/current.jsonl"))
            .unwrap()
            .lines()
            .filter_map(|line| {
                let line: Value = serde_json::from_str(line).unwrap();
                if line["category"] != "market" {
                    return None;
                }
                serde_json::from_str::<Value>(line["message"].as_str()?).ok()
            })
            .filter_map(|phase| match phase["event"].as_str()? {
                "websocket-handshake-start" => phase["initialStreams"].as_u64(),
                _ => None,
            })
            .collect::<Vec<_>>();
        assert_eq!(phases, [6, 0]);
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
    fn directory_projects_price_metadata_and_reuses_an_identical_table() {
        let row = json!({
            "symbol":"BTCUSDT","baseAsset":"BTC","quoteAsset":"USDT","contractType":"PERPETUAL",
            "status":"TRADING","orderTypes":[{"ignored":[1,2,3]}],
            "filters":[false,{"filterType":"LOT_SIZE","tickSize":"999"},
                {"filterType":"PRICE_FILTER","tickSize":"0.000000000000000001"}],
        });
        let body = json!({"symbols":[false,row.clone()],"rateLimits":[{"x":[]}]});
        let parse = || parse_catalog(&body.to_string()).unwrap();
        let mut state = Snapshot::default();
        let first = state.update_catalog(parse());
        assert_eq!(first.len(), 1);
        assert_eq!(first[0].tick_size, "0.000000000000000001");
        assert_eq!(
            serde_json::to_value(&state).unwrap()["catalog"][0]["symbol"],
            "BTCUSDT"
        );
        assert!(Arc::ptr_eq(&first, &state.update_catalog(parse())));
        assert_eq!(state.catalog_revision, 1);
        assert!(
            parse_catalog(&json!({"symbols":[row.clone(),row]}).to_string())
                .unwrap_err()
                .contains("目录合约重复")
        );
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
    fn wire_projection_preserves_escaped_symbols_and_rejects_null_market_identity() {
        let future = catalog();
        let key = MarketKey::binance("BTCUSDT", PriceKind::Last);
        let desired = HashSet::from([key.clone()]);
        let text = r#"{"stream":"btcusdt@aggTrade","data":{"E":2,"T":1,"q":"0.1","e":"aggTrade","st":1,"a":17,"s":"B\u0054CUSDT","p":"0.100000000000000001"}}"#;
        assert!(matches!(
            parse_market_frame(text, &future, &desired, "usd_m").unwrap(),
            Some(Parsed::Price {key:received, price:(raw,_), time:1, trade_id:Some(17)})
                if received == key && raw == "0.100000000000000001"
        ));
        let invalid_stream = text.replace("btcusdt@", "BTCUSDT@");
        assert!(parse_market_frame(&invalid_stream, &future, &desired, "usd_m").is_err());
        let ack = WireFrame::read(r#"{"id":null,"code":null}"#).unwrap();
        assert!(ack.subscription_reply().is_err());

        let spot_key = MarketKey::spot("BTCUSDT");
        let spot = vec![Contract {
            market: "spot".into(),
            ..future[0].clone()
        }];
        let text = text.replace(r#""st":1"#, r#""st":null"#);
        assert!(parse_market_frame(&text, &spot, &HashSet::from([spot_key]), "spot").is_err());
    }
    #[test]
    fn decoded_ticker_mark_price_and_subscription_replies_keep_protocol_checks() {
        let catalog = catalog();
        let keys = HashSet::from([MarketKey::binance("BTCUSDT", PriceKind::Mark)]);
        let mut ticker = json!({"stream":"btcusdt@ticker","data":{"e":"24hrTicker","s":"BTCUSDT","c":"20.1","P":"1.25","E":100,"st":1}});
        assert!(matches!(
            parse_market_frame(&ticker.to_string(), &catalog, &keys, "usd_m").unwrap(),
            Some(Parsed::Ticker { symbol, value }) if symbol == "BTCUSDT" && value["time"] == 100
        ));
        ticker["stream"] = json!("ethusdt@ticker");
        assert!(parse_market_frame(&ticker.to_string(), &catalog, &keys, "usd_m").is_err());

        let mark = json!({"e":"markPriceUpdate","s":"BTCUSDT","p":"20.2","E":101,"st":1});
        assert!(matches!(
            parse_market_frame(&mark.to_string(), &catalog, &keys, "usd_m").unwrap(),
            Some(Parsed::Price { key, time: 101, .. }) if key.price_kind == PriceKind::Mark
        ));
        assert!(
            parse_market_frame(&json!({"id":1}).to_string(), &catalog, &keys, "usd_m")
                .unwrap()
                .is_none()
        );
        assert!(parse_market_frame(
            &json!({"id":1,"code":2}).to_string(),
            &catalog,
            &keys,
            "usd_m"
        )
        .is_err_and(|error| error.starts_with("SUBSCRIBE_FAILED")));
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
        }) = parse_market_frame(&mark.to_string(), &ordered, &keys, "usd_m").unwrap()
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
        assert!(
            parse_market_frame(&mark.to_string(), &ordered, &keys, "usd_m")
                .unwrap()
                .is_none()
        );
        mark["s"] = json!("XRPUSDT");
        assert!(
            parse_market_frame(&mark.to_string(), &ordered, &keys, "usd_m")
                .is_err_and(|error| error.starts_with("UNKNOWN_CONTRACT"))
        );
    }
    #[test]
    fn shared_streams_deduplicate_and_unrelated_consumers_keep_their_keys() {
        let a = MarketKey::binance("BTCUSDT", PriceKind::Last);
        let b = MarketKey::binance("BTCUSDT", PriceKind::Mark);
        assert_eq!(streams(&HashSet::from([a.clone(), a, b])).len(), 5);
    }
}
