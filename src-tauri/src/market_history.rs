//! 币安公开历史行情。请求只接受已登记的标的身份和受限时间参数。
use crate::{
    alerts::{parse_price, MarketKey, PriceKind},
    network::{self, NetworkConfig},
    store::{err, AppResult},
};
use rusqlite::{params, Connection, TransactionBehavior};
use serde::Deserialize;
use serde_json::{json, Value};
use std::{
    collections::{BTreeSet, HashMap},
    path::{Path, PathBuf},
    sync::{Arc, Mutex as StdMutex, OnceLock},
    time::{Duration, Instant},
};
use tokio::sync::{Mutex, Semaphore};

#[derive(Clone, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Request {
    pub key: MarketKey,
    interval: String,
    limit: u16,
    end_time: Option<u64>,
    start_time: Option<u64>,
    #[serde(default)]
    pub cached_only: bool,
    #[serde(default)]
    background: bool,
}

impl Request {
    fn url(&self, interest: bool) -> AppResult<url::Url> {
        self.key.validate()?;
        let valid = if interest {
            self.key.market == "usd_m"
                && self.key.price_kind == PriceKind::Last
                && matches!(
                    self.interval.as_str(),
                    "5m" | "15m" | "30m" | "1h" | "2h" | "4h" | "6h" | "12h" | "1d"
                )
        } else {
            matches!(
                self.interval.as_str(),
                "1m" | "3m"
                    | "5m"
                    | "15m"
                    | "30m"
                    | "1h"
                    | "2h"
                    | "4h"
                    | "6h"
                    | "8h"
                    | "12h"
                    | "1d"
                    | "3d"
                    | "1w"
            )
        };
        if !valid
            || !(1..=500).contains(&self.limit)
            || self.end_time.is_some_and(|time| {
                time == 0 || time > crate::store::now_ms().saturating_add(60_000)
            })
            || self.start_time.is_some_and(|time| {
                interest || time == 0 || time > self.end_time.unwrap_or_else(crate::store::now_ms)
            })
        {
            return Err("INVALID_ARGUMENT: 图表周期、数量或时间无效".into());
        }
        let address = match (interest, self.key.market.as_str(), self.key.price_kind) {
            (true, _, _) => "https://fapi.binance.com/futures/data/openInterestHist",
            (false, "spot", _) => "https://data-api.binance.vision/api/v3/klines",
            (false, _, PriceKind::Mark) => "https://fapi.binance.com/fapi/v1/markPriceKlines",
            (false, _, _) => "https://fapi.binance.com/fapi/v1/klines",
        };
        let mut url = url::Url::parse(address).map_err(err)?;
        let mut query = url.query_pairs_mut();
        query
            .append_pair("symbol", &self.key.symbol)
            .append_pair(if interest { "period" } else { "interval" }, &self.interval)
            .append_pair("limit", &self.limit.to_string());
        if let Some(time) = self.end_time {
            query.append_pair("endTime", &time.to_string());
        }
        if let Some(time) = self.start_time {
            query.append_pair("startTime", &time.to_string());
        }
        drop(query);
        Ok(url)
    }

    fn series(&self) -> String {
        series_id(&self.key, &self.interval)
    }
}

type Sample = Arc<Mutex<Option<(Instant, Value)>>>;
pub struct History {
    samples: Mutex<HashMap<(String, url::Url), Sample>>,
    slots: Semaphore,
    background: Semaphore,
    limits: StdMutex<HashMap<(String, &'static str), Cooldown>>,
    disk: Arc<Disk>,
}
impl Default for History {
    fn default() -> Self {
        Self {
            samples: Default::default(),
            slots: Semaphore::new(8),
            background: Semaphore::new(1),
            limits: Default::default(),
            disk: Default::default(),
        }
    }
}

impl History {
    pub async fn get(
        &self,
        mut args: Request,
        config: &NetworkConfig,
        interest: bool,
        store: &crate::store::Store,
        source_now: Option<u64>,
    ) -> AppResult<Value> {
        args.url(interest)?;
        let now = source_now.unwrap_or_else(crate::store::now_ms);
        let requested_limit = args.limit;
        let disk_read = if interest {
            Cached::default()
        } else {
            self.cached(&store.root, &args, now).await
        };
        if args.cached_only || (args.end_time.is_some() && disk_read.complete) {
            return Ok(json!({"key":args.key,"interval":args.interval,"rows":disk_read.rows}));
        }
        let fill = !interest
            && args.end_time.is_none()
            && args.start_time.is_none()
            && disk_read.covered_rows
            && disk_read.rows.len() == usize::from(args.limit);
        let mut incremental = false;
        if fill {
            if let Some(last) = disk_read.rows.last().and_then(|row| row["time"].as_u64()) {
                let missing = now
                    .saturating_sub(last)
                    .div_ceil(interval_ms(&args.interval))
                    + 2;
                if missing < u64::from(requested_limit) {
                    args.start_time = Some(last);
                    args.limit = missing as u16;
                    incremental = true;
                }
            }
        }
        let url = args.url(interest)?;
        let key = (serde_json::to_string(config).map_err(err)?, url.clone());
        let bucket = if interest {
            "openInterestHist"
        } else if args.key.market == "spot" {
            "spot"
        } else {
            "usd_m"
        };
        let limit_key = (key.0.clone(), bucket);
        let sample = {
            let mut cache = self.samples.lock().await;
            if cache.len() >= 256 && !cache.contains_key(&key) {
                cache.retain(|_, item| {
                    item.try_lock().map_or(true, |entry| {
                        entry
                            .as_ref()
                            .is_some_and(|(at, _)| at.elapsed() < Duration::from_secs(60))
                    }) || Arc::strong_count(item) > 1
                });
            }
            if cache.len() >= 256 && !cache.contains_key(&key) {
                return Err("BUSY: 图表请求较多，请稍后重试".into());
            }
            cache.entry(key).or_default().clone()
        };
        let value = tokio::time::timeout(Duration::from_secs(10), async {
            let mut entry = sample.lock().await;
            let ttl = if interest { 30 } else { 8 };
            if let Some((_, value)) = entry
                .as_ref()
                .filter(|(at, _)| at.elapsed() < Duration::from_secs(ttl))
            {
                return Ok(value.clone());
            }
            self.check_limit(&limit_key)?;
            let background = if args.background {
                Some(self.background.acquire().await.map_err(err)?)
            } else {
                None
            };
            let permit = self.slots.acquire().await.map_err(err)?;
            self.check_limit(&limit_key)?;
            let bytes = network::http_get_bounded_observed(
                config,
                url.as_str(),
                512 * 1024,
                &[],
                |status, headers| {
                    self.observe(&limit_key, url.path(), status, headers, store);
                },
            )
            .await?;
            drop(permit);
            drop(background);
            let value = parse(
                &args,
                interest,
                serde_json::from_slice(&bytes).map_err(err)?,
            )?;
            if let Some(cutoff) = source_now.filter(|_| !interest) {
                self.save_rest(
                    &store.root,
                    &args,
                    value["rows"].as_array().unwrap(),
                    cutoff.saturating_sub(5_000),
                )
                .await;
            }
            *entry = Some((Instant::now(), value.clone()));
            Ok(value)
        })
        .await
        .unwrap_or_else(|_| Err("DATA_UNAVAILABLE: 图表请求超时".into()));
        let mut value = match value {
            Ok(value) => value,
            Err(error) if !disk_read.rows.is_empty() => {
                return Ok(
                    json!({"key":args.key,"interval":args.interval,"rows":disk_read.rows,"stale":true,
                    "warning":error}),
                );
            }
            Err(error) => return Err(error),
        };
        if !interest {
            let rows = value["rows"].as_array_mut().unwrap();
            if incremental {
                let mut merged = std::collections::BTreeMap::new();
                for row in disk_read.rows.into_iter().chain(std::mem::take(rows)) {
                    merged.insert(row["time"].as_u64().unwrap(), row);
                }
                let skip = merged.len().saturating_sub(usize::from(requested_limit));
                rows.extend(merged.into_values().skip(skip));
            }
        }
        Ok(value)
    }

    fn check_limit(&self, key: &(String, &'static str)) -> AppResult<()> {
        let limits = self.limits.lock().map_err(err)?;
        if let Some(wait) = limits
            .get(key)
            .and_then(|state| state.until.checked_duration_since(Instant::now()))
        {
            return Err(format!(
                "RATE_LIMITED: 币安行情限流，约 {} 秒后重试",
                wait.as_secs() + 1
            ));
        }
        Ok(())
    }

    fn observe(
        &self,
        key: &(String, &'static str),
        path: &str,
        status: reqwest::StatusCode,
        headers: &reqwest::header::HeaderMap,
        store: &crate::store::Store,
    ) {
        let Ok(mut limits) = self.limits.lock() else {
            return;
        };
        let now = Instant::now();
        if !matches!(status.as_u16(), 429 | 418) {
            if status.is_success() && limits.get(key).is_some_and(|state| now >= state.until) {
                limits.remove(key);
            }
            return;
        }
        limits.retain(|_, state| {
            now.saturating_duration_since(state.until) < Duration::from_secs(3600)
        });
        let state = limits.entry(key.clone()).or_insert(Cooldown {
            until: now,
            attempts: 0,
        });
        let retry_after = headers
            .get("retry-after")
            .and_then(|value| value.to_str().ok())
            .and_then(|value| {
                value.parse::<u64>().ok().or_else(|| {
                    chrono::DateTime::parse_from_rfc2822(value)
                        .ok()
                        .map(|at| (at.timestamp() - chrono::Utc::now().timestamp()).max(0) as u64)
                })
            });
        let was_cooling = now < state.until;
        let fallback = if status.as_u16() == 418 {
            120
        } else {
            15 << state.attempts.min(4)
        };
        let seconds = retry_after.unwrap_or(fallback).clamp(1, 3 * 24 * 3600);
        if !was_cooling || retry_after.is_some() || status.as_u16() == 418 {
            state.until = state.until.max(now + Duration::from_secs(seconds));
        }
        if !was_cooling {
            state.attempts = state.attempts.saturating_add(1);
        }
        let wait = state.until.saturating_duration_since(now).as_secs();
        drop(limits);
        let weight = headers
            .get("x-mbx-used-weight-1m")
            .and_then(|value| value.to_str().ok())
            .and_then(|value| value.parse::<u64>().ok());
        let _ = store.log(
            "market_history",
            &format!(
                "{path} HTTP {}，冷却 {wait} 秒，本分钟已用权重 {weight:?}",
                status.as_u16()
            ),
        );
    }

    async fn cached(&self, root: &Path, args: &Request, now: u64) -> Cached {
        let series = args.series();
        let limit = args.limit;
        let start = args.start_time.unwrap_or(0);
        let end = args.end_time.unwrap_or(now);
        let oldest_first = args.key.market == "spot" && args.start_time.is_some();
        self.disk.task(root, move |db| {
            let order = if oldest_first { "ASC" } else { "DESC" };
            let mut query = db.prepare_cached(&format!(
                "SELECT row FROM candle_cache WHERE series=?1 AND time BETWEEN ?2 AND ?3
                 ORDER BY time {order} LIMIT ?4",
            ))?;
            let mut rows = query.query_map(params![series, start, end, limit], |row| row.get::<_, String>(0))?
                .collect::<Result<Vec<_>, _>>()?.into_iter()
                .filter_map(|row| serde_json::from_str::<Value>(&row).ok()).collect::<Vec<_>>();
            rows.retain(|row| row["time"].is_u64());
            if !oldest_first {
                rows.reverse();
            }
            let head = rows.first().and_then(|row| row["time"].as_u64());
            let tail = rows.last().and_then(|row| row["time"].as_u64());
            let covers = |lo, hi| db.query_row(
                "SELECT EXISTS(SELECT 1 FROM candle_coverage WHERE series=?1 AND lo<=?2 AND hi>=?3)",
                params![series, lo, hi], |row| row.get::<_, bool>(0),
            );
            let covered_rows = head.zip(tail).is_some_and(|(lo, hi)| covers(lo, hi).unwrap_or(false));
            let complete = if start != 0 {
                covers(start, end)?
            } else {
                rows.len() == usize::from(limit) && covers(head.unwrap_or(end), end)?
            };
            Ok(Cached { rows, complete, covered_rows })
        }).await.unwrap_or_default()
    }

    async fn save_rest(&self, root: &Path, args: &Request, rows: &[Value], source_cutoff: u64) {
        let series = args.series();
        let page_full = rows.len() == usize::from(args.limit);
        let earliest = if page_full {
            rows.first().and_then(|row| row["time"].as_u64())
        } else {
            args.start_time
                .or_else(|| rows.first().and_then(|row| row["time"].as_u64()))
        };
        let end = args.end_time.unwrap_or(source_cutoff).min(source_cutoff);
        let closed = rows
            .iter()
            .take_while(|row| row["closeTime"].as_u64().unwrap_or(u64::MAX) < source_cutoff)
            .cloned()
            .collect::<Vec<_>>();
        // 满页可能被 limit 截断，只确认到最后一根已返回的 K 线边界。
        let first_unclosed = rows.get(closed.len()).and_then(|row| row["time"].as_u64());
        let confirmed_end = if let Some(time) = first_unclosed {
            end.min(time.saturating_sub(1))
        } else if page_full {
            end.min(
                closed
                    .last()
                    .and_then(|row| row["closeTime"].as_u64())
                    .unwrap_or(0),
            )
        } else {
            end
        };
        self.disk
            .save(
                root,
                series,
                closed,
                earliest
                    .filter(|lo| *lo <= confirmed_end)
                    .map(|lo| (lo, confirmed_end)),
            )
            .await;
    }

    pub fn live(
        &self,
        root: &Path,
        live: &ChartStreams,
        owner: &str,
        request: LiveRequest,
        generation: u64,
        connected: bool,
    ) -> AppResult<Value> {
        request.validate()?;
        let _ = live.cache.set((root.to_path_buf(), self.disk.clone()));
        live.poll(owner, request, generation, connected)
    }
}

#[derive(Default)]
struct Disk {
    connection: Arc<StdMutex<Option<Connection>>>,
}

impl Disk {
    async fn save(
        &self,
        root: &Path,
        series: String,
        rows: Vec<Value>,
        coverage: Option<(u64, u64)>,
    ) {
        if rows.is_empty() && coverage.is_none() {
            return;
        }
        self.task(root, move |db| {
            let tx = db.transaction()?;
            for row in rows {
                tx.execute("INSERT INTO candle_cache(series,time,row) VALUES(?1,?2,?3)
                    ON CONFLICT(series,time) DO UPDATE SET row=excluded.row",
                    params![series, row["time"].as_u64(), row.to_string()])?;
            }
            if let Some((mut lo, mut hi)) = coverage {
                let (a,b): (Option<u64>,Option<u64>) = tx.query_row(
                    "SELECT min(lo),max(hi) FROM candle_coverage WHERE series=?1 AND lo<=?2 AND hi>=?3",
                    params![series, hi.saturating_add(1), lo.saturating_sub(1)], |row| Ok((row.get(0)?,row.get(1)?)))?;
                lo = lo.min(a.unwrap_or(lo));
                hi = hi.max(b.unwrap_or(hi));
                tx.execute("DELETE FROM candle_coverage WHERE series=?1 AND lo>=?2 AND hi<=?3", params![series,lo,hi])?;
                tx.execute("INSERT INTO candle_coverage VALUES(?1,?2,?3)", params![series,lo,hi])?;
            }
            let evicted = tx.execute("DELETE FROM candle_cache WHERE rowid IN (
                SELECT rowid FROM candle_cache ORDER BY time LIMIT
                (SELECT max(0,count(*)-60000) FROM candle_cache))", [])?;
            if evicted > 0 {
                tx.execute("DELETE FROM candle_coverage WHERE lo < coalesce(
                    (SELECT min(time) FROM candle_cache WHERE series=candle_coverage.series), ?1)",
                    [crate::store::now_ms()])?;
            }
            tx.commit()
        }).await;
    }

    async fn task<T: Send + 'static>(
        &self,
        root: &Path,
        task: impl FnOnce(&mut Connection) -> rusqlite::Result<T> + Send + 'static,
    ) -> Option<T> {
        let disk = self.connection.clone();
        let path: PathBuf = root.join("market-cache.sqlite");
        tokio::task::spawn_blocking(move || {
            let mut guard = disk.lock().ok()?;
            if guard.is_none() {
                let mut db = Connection::open(path).ok()?;
                db.execute_batch(
                    "PRAGMA journal_mode=WAL; PRAGMA synchronous=NORMAL;
                    PRAGMA max_page_count=16384;
                    CREATE TABLE IF NOT EXISTS candle_cache (
                        series TEXT NOT NULL, time INTEGER NOT NULL, row TEXT NOT NULL,
                        PRIMARY KEY(series,time));
                    CREATE INDEX IF NOT EXISTS candle_cache_age ON candle_cache(time);
                    CREATE TABLE IF NOT EXISTS candle_coverage (
                        series TEXT NOT NULL, lo INTEGER NOT NULL, hi INTEGER NOT NULL,
                        PRIMARY KEY(series,lo));",
                )
                .ok()?;
                let tx = db
                    .transaction_with_behavior(TransactionBehavior::Immediate)
                    .ok()?;
                let version: u32 = tx
                    .pragma_query_value(None, "user_version", |row| row.get(0))
                    .ok()?;
                if version == 0 {
                    // 旧版可能错误标记覆盖范围，保留已收盘数据，重新确认覆盖区间。
                    tx.execute("DELETE FROM candle_coverage", []).ok()?;
                    tx.pragma_update(None, "user_version", 1).ok()?;
                }
                tx.commit().ok()?;
                *guard = Some(db);
            }
            task(guard.as_mut()?).ok()
        })
        .await
        .ok()
        .flatten()
    }
}

fn series_id(key: &MarketKey, interval: &str) -> String {
    format!(
        "{}/{}/{}/{:?}/{}",
        key.exchange, key.market, key.symbol, key.price_kind, interval
    )
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct LiveRequest {
    pub key: MarketKey,
    pub interval: String,
    #[serde(default)]
    pub release: bool,
}

impl LiveRequest {
    fn validate(&self) -> AppResult<()> {
        if self.key.price_kind != PriceKind::Last {
            return Err("INVALID_ARGUMENT: K 线推送仅支持成交价".into());
        }
        Request {
            key: self.key.clone(),
            interval: self.interval.clone(),
            limit: 1,
            end_time: None,
            start_time: None,
            cached_only: false,
            background: false,
        }
        .url(false)?;
        Ok(())
    }
    fn stream(&self) -> String {
        format!("{}@kline_{}", self.key.symbol.to_lowercase(), self.interval)
    }
}

struct Lease {
    stream: String,
    expires: Instant,
    key: MarketKey,
    interval: String,
}

struct LiveRow {
    event_time: u64,
    generation: u64,
    row: Value,
}

#[derive(Default)]
struct LiveState {
    leases: HashMap<String, Lease>,
    rows: HashMap<String, Vec<LiveRow>>,
}

impl LiveState {
    fn prune(&mut self) {
        let now = Instant::now();
        self.leases.retain(|_, lease| lease.expires > now);
        self.rows
            .retain(|stream, _| self.leases.values().any(|lease| lease.stream == *stream));
    }
}

#[derive(Default)]
pub struct ChartStreams {
    state: StdMutex<LiveState>,
    cache: OnceLock<(PathBuf, Arc<Disk>)>,
}

impl ChartStreams {
    fn poll(
        &self,
        owner: &str,
        request: LiveRequest,
        generation: u64,
        connected: bool,
    ) -> AppResult<Value> {
        let mut state = self.state.lock().map_err(err)?;
        let stream = request.stream();
        if request.release {
            if state
                .leases
                .get(owner)
                .is_some_and(|lease| lease.stream == stream)
            {
                state.leases.remove(owner);
            }
            state.prune();
            return Ok(Value::Null);
        }
        state.prune();
        if state.leases.len() >= 48 && !state.leases.contains_key(owner) {
            return Err("BUSY: K 线窗口过多".into());
        }
        state.leases.insert(
            owner.into(),
            Lease {
                stream: stream.clone(),
                expires: Instant::now() + Duration::from_secs(12),
                key: request.key,
                interval: request.interval,
            },
        );
        let rows: Vec<_> = state
            .rows
            .get(&stream)
            .into_iter()
            .flatten()
            .filter(|row| connected && row.generation == generation)
            .collect();
        let event_time = rows.iter().map(|row| row.event_time).max();
        let rows = rows.iter().map(|row| &row.row).collect::<Vec<_>>();
        Ok(
            json!({"generation":generation,"connected":connected,"eventTime":event_time,"rows":rows}),
        )
    }

    pub fn streams(&self, keys: &std::collections::HashSet<MarketKey>) -> BTreeSet<String> {
        let Ok(mut state) = self.state.lock() else {
            return BTreeSet::new();
        };
        state.prune();
        state
            .leases
            .values()
            .filter(|lease| keys.contains(&lease.key))
            .map(|lease| lease.stream.clone())
            .collect()
    }

    pub fn record(&self, frame: &Value, generation: u64, source_now: u64) {
        let Some(stream) = frame["stream"].as_str() else {
            return;
        };
        let data = &frame["data"];
        let Some(event_time) = data["E"].as_u64().filter(|time| {
            *time <= source_now.saturating_add(5_000) && source_now.saturating_sub(*time) < 60_000
        }) else {
            return;
        };
        let Ok(mut state) = self.state.lock() else {
            return;
        };
        let Some(lease) = state
            .leases
            .values()
            .find(|lease| lease.stream == stream && lease.expires > Instant::now())
        else {
            return;
        };
        let series = series_id(&lease.key, &lease.interval);
        let Ok(row) = stream_row(data, &lease.key, &lease.interval) else {
            return;
        };
        let time = row["time"].as_u64().unwrap();
        if time > event_time
            || (row["closed"] == true && row["closeTime"].as_u64().unwrap() > event_time)
        {
            return;
        }
        let rows = state.rows.entry(stream.into()).or_default();
        rows.retain(|row| row.generation == generation);
        let mut finalize = row["closed"] == true;
        match rows.binary_search_by_key(&time, |entry| entry.row["time"].as_u64().unwrap()) {
            Ok(index) => {
                let entry = &mut rows[index];
                let already_closed = entry.row["closed"] == true;
                if event_time < entry.event_time || (already_closed && !finalize) {
                    return;
                }
                finalize &= !already_closed;
                *entry = LiveRow {
                    event_time,
                    generation,
                    row: row.clone(),
                };
            }
            Err(index) => rows.insert(
                index,
                LiveRow {
                    event_time,
                    generation,
                    row: row.clone(),
                },
            ),
        }
        if rows.len() > 4 {
            rows.remove(0);
        }
        drop(state);
        if finalize {
            if let Some((root, disk)) = self.cache.get().cloned() {
                tokio::spawn(async move {
                    disk.save(&root, series, vec![row], None).await;
                });
            }
        }
    }
}

fn stream_row(data: &Value, key: &MarketKey, interval: &str) -> AppResult<Value> {
    let k = &data["k"];
    if data["s"] != key.symbol.as_str() || k["s"] != key.symbol.as_str() || k["i"] != interval {
        return Err("WRONG_MARKET: K 线推送身份不匹配".into());
    }
    let time = k["t"]
        .as_u64()
        .filter(|time| *time != 0)
        .ok_or("PROTOCOL_CHANGED: K 线开盘时间无效")?;
    let close_time = k["T"]
        .as_u64()
        .filter(|close| *close >= time)
        .ok_or("PROTOCOL_CHANGED: K 线收盘时间无效")?;
    let closed = k["x"]
        .as_bool()
        .ok_or("PROTOCOL_CHANGED: K 线收盘标志无效")?;
    let open = decimal(&k["o"], false)?;
    let high = decimal(&k["h"], false)?;
    let low = decimal(&k["l"], false)?;
    let close = decimal(&k["c"], false)?;
    let volume = decimal(&k["v"], true)?;
    check_ohlc(open, high, low, close)?;
    Ok(
        json!({"time":time, "closeTime":close_time, "open":open, "high":high, "low":low, "close":close,
        "volume":volume, "closed":closed}),
    )
}

#[derive(Default)]
struct Cached {
    rows: Vec<Value>,
    complete: bool,
    covered_rows: bool,
}

struct Cooldown {
    until: Instant,
    attempts: u32,
}

fn interval_ms(interval: &str) -> u64 {
    let (count, unit) = interval.split_at(interval.len() - 1);
    let minutes = match unit {
        "m" => 1,
        "h" => 60,
        "d" => 1440,
        _ => 10080,
    };
    count.parse::<u64>().unwrap_or(1) * minutes * 60_000
}

fn decimal(field: &Value, zero_ok: bool) -> AppResult<&str> {
    let text = field.as_str().ok_or("PROTOCOL_CHANGED: 历史数值缺失")?;
    if zero_ok
        && text.len() <= 64
        && text.split('.').count() <= 2
        && text
            .split('.')
            .all(|part| !part.is_empty() && part.bytes().all(|c| c == b'0'))
    {
        return Ok(text);
    }
    parse_price(text)?;
    Ok(text)
}

fn check_ohlc(open: &str, high: &str, low: &str, close: &str) -> AppResult<()> {
    let open = parse_price(open)?;
    let close = parse_price(close)?;
    if parse_price(high)? < open.max(close) || parse_price(low)? > open.min(close) {
        return Err("PROTOCOL_CHANGED: K线高低价无效".into());
    }
    Ok(())
}

fn parse(args: &Request, interest: bool, response: Value) -> AppResult<Value> {
    let rows = response
        .as_array()
        .filter(|rows| rows.len() <= args.limit as usize)
        .ok_or("PROTOCOL_CHANGED: 历史返回格式异常")?;
    let mut points = Vec::with_capacity(rows.len());
    let mut previous = 0;
    for row in rows {
        let time = (if interest {
            row["timestamp"].as_u64()
        } else {
            row[0].as_u64()
        })
        .filter(|time| *time > previous)
        .ok_or("PROTOCOL_CHANGED: 历史时间无效或重复")?;
        previous = time;
        if interest {
            if row["symbol"] != args.key.symbol {
                return Err("WRONG_MARKET: 未平仓量标的身份不匹配".into());
            }
            points.push(json!({"time":time,"value":decimal(&row["sumOpenInterest"],true)?}));
        } else {
            let open = decimal(&row[1], false)?;
            let high = decimal(&row[2], false)?;
            let low = decimal(&row[3], false)?;
            let close = decimal(&row[4], false)?;
            let close_time = row[6]
                .as_u64()
                .filter(|close| *close >= time)
                .ok_or("PROTOCOL_CHANGED: K线收盘时间无效")?;
            let volume = if args.key.price_kind == PriceKind::Last {
                Some(decimal(&row[5], true)?)
            } else {
                None
            };
            check_ohlc(open, high, low, close)?;
            points.push(json!({"time":time,"closeTime":close_time,"open":open,"high":high,"low":low,"close":close,"volume":volume}));
        }
    }
    Ok(json!({"key":args.key,"interval":args.interval,"rows":points}))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn request(key: MarketKey) -> Request {
        Request {
            key,
            interval: "5m".into(),
            limit: 2,
            end_time: None,
            start_time: None,
            cached_only: false,
            background: false,
        }
    }

    fn test_dir() -> PathBuf {
        let path = std::env::temp_dir().join(format!("souldesk-candles-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir(&path).unwrap();
        path
    }

    #[test]
    fn endpoints_and_payloads_keep_price_and_market_identity() {
        let mut request = request(MarketKey::spot("BTCUSDT"));
        assert_eq!(request.url(false).unwrap().path(), "/api/v3/klines");
        assert!(request.url(true).is_err());
        let rows = json!([[100, "1", "3", "1", "2", "0.000", 199]]);
        assert_eq!(
            parse(&request, false, rows.clone()).unwrap()["rows"][0]["volume"],
            "0.000"
        );
        request.key = MarketKey::binance("BTCUSDT", PriceKind::Mark);
        assert_eq!(
            request.url(false).unwrap().path(),
            "/fapi/v1/markPriceKlines"
        );
        assert!(parse(&request, false, rows).unwrap()["rows"][0]["volume"].is_null());
        assert!(parse(
            &request,
            true,
            json!([{"symbol":"ETHUSDT","timestamp":100,"sumOpenInterest":"10"}])
        )
        .is_err());
    }

    #[tokio::test]
    async fn settled_rows_survive_reopen_and_do_not_claim_unfetched_ranges() {
        let root = test_dir();
        let mut request = request(MarketKey::spot("BTCUSDT"));
        request.end_time = Some(1500);
        let seeded = parse(
            &request,
            false,
            json!([
                [100, "1", "3", "1", "2", "0", 599],
                [1100, "2", "4", "2", "3", "5", 1599]
            ]),
        )
        .unwrap();
        {
            let history = History::default();
            history
                .save_rest(&root, &request, seeded["rows"].as_array().unwrap(), 1500)
                .await;
        }
        let history = History::default();
        let cached = history.cached(&root, &request, 1500).await;
        assert_eq!(cached.rows.len(), 1);
        assert!(!cached.complete);
        request.limit = 1;
        request.end_time = Some(1099);
        assert!(history.cached(&root, &request, 1500).await.complete);
        request.key = MarketKey::binance("BTCUSDT", PriceKind::Last);
        assert!(history.cached(&root, &request, 1500).await.rows.is_empty());
    }

    #[tokio::test]
    async fn truncated_spot_page_requires_a_refill_and_complete_cache_keeps_rest_order() {
        let store = crate::store::Store::open(test_dir()).unwrap();
        let history = History::default();
        let config = NetworkConfig::Direct;
        let mut request = request(MarketKey::spot("BTCUSDT"));
        request.start_time = Some(300_000);
        request.end_time = Some(1_499_999);
        let now = 1_560_000;
        let rows = (1..=4)
            .map(|n| json!({"time": n * 300_000, "closeTime": (n + 1) * 300_000 - 1}))
            .collect::<Vec<_>>();
        history
            .save_rest(&store.root, &request, &rows[..2], now)
            .await;

        // 模拟补齐时网络限流，部分缓存只能作为带警告的回退数据。
        history.observe(
            &(serde_json::to_string(&config).unwrap(), "spot"),
            "/api/v3/klines",
            reqwest::StatusCode::TOO_MANY_REQUESTS,
            &Default::default(),
            &store,
        );
        request.limit = 4;
        let partial = history
            .get(request.clone(), &config, false, &store, Some(now))
            .await
            .unwrap();
        assert_eq!(partial["rows"], json!(rows[..2]));
        assert_eq!(partial["stale"], true);
        assert!(partial["warning"]
            .as_str()
            .unwrap()
            .contains("RATE_LIMITED"));

        request.limit = 8;
        history.save_rest(&store.root, &request, &rows, now).await;
        request.limit = 2;
        let from_start = history
            .get(request.clone(), &config, false, &store, Some(now))
            .await
            .unwrap();
        assert_eq!(from_start["rows"], json!(rows[..2]));
        assert!(from_start.get("stale").is_none());

        request.start_time = None;
        let from_end = history
            .get(request, &config, false, &store, Some(now))
            .await
            .unwrap();
        assert_eq!(from_end["rows"], json!(rows[2..]));
        assert!(from_end.get("stale").is_none());
    }

    #[tokio::test]
    async fn reopening_a_legacy_cache_discards_coverage_but_keeps_closed_rows() {
        let root = test_dir();
        let mut request = request(MarketKey::spot("BTCUSDT"));
        request.start_time = Some(300_000);
        request.end_time = Some(1_499_999);
        let rows = [json!({"time":300_000, "closeTime":599_999})];
        {
            let history = History::default();
            history.save_rest(&root, &request, &rows, 600_000).await;
        }
        {
            let db = Connection::open(root.join("market-cache.sqlite")).unwrap();
            db.pragma_update(None, "user_version", 0).unwrap();
            let changed = db
                .execute(
                    "UPDATE candle_coverage SET hi=?1 WHERE series=?2",
                    params![request.end_time, request.series()],
                )
                .unwrap();
            assert_eq!(changed, 1);
        }
        let history = History::default();
        let cached = history.cached(&root, &request, 1_560_000).await;
        assert_eq!(cached.rows, rows);
        assert!(!cached.complete);
        assert!(!cached.covered_rows);
    }

    #[tokio::test]
    async fn live_leases_share_a_stream_and_closed_events_are_persisted() {
        let root = test_dir();
        let history = History::default();
        let stream = ChartStreams::default();
        let key = MarketKey::binance("BTCUSDT", PriceKind::Last);
        let call = |owner, release, generation| {
            history
                .live(
                    &root,
                    &stream,
                    owner,
                    LiveRequest {
                        key: key.clone(),
                        interval: "5m".into(),
                        release,
                    },
                    generation,
                    true,
                )
                .unwrap()
        };
        let keys = std::collections::HashSet::from([key.clone()]);
        call("window-a", false, 3);
        call("window-b", false, 3);
        assert_eq!(
            stream.streams(&keys),
            BTreeSet::from(["btcusdt@kline_5m".into()])
        );
        call("window-a", true, 3);
        assert_eq!(stream.streams(&keys).len(), 1);

        let mut frame = json!({"stream":"btcusdt@kline_5m","data":{"e":"kline","E":300001,"s":"BTCUSDT",
            "k":{"t":100,"T":299999,"s":"ETHUSDT","i":"5m","o":"10","c":"11","h":"12","l":"9","v":"15","x":true}}});
        stream.record(&frame, 3, 300001);
        assert_eq!(call("window-b", false, 3)["rows"], json!([]));
        frame["data"]["k"]["s"] = json!("BTCUSDT");
        stream.record(&frame, 3, 300001);
        frame["data"]["k"]["x"] = json!(false);
        stream.record(&frame, 3, 300001);
        assert_eq!(call("window-b", false, 3)["rows"][0]["closed"], true);
        assert_eq!(call("window-b", false, 4)["rows"], json!([]));
        call("window-b", true, 4);
        assert!(stream.streams(&keys).is_empty());
        tokio::time::timeout(Duration::from_secs(2), async {
            let request = request(key);
            loop {
                let cached = history.cached(&root, &request, 300001).await;
                if let Some(row) = cached.rows.first() {
                    assert_eq!(row["close"], "11");
                    break;
                }
                tokio::task::yield_now().await;
            }
        })
        .await
        .unwrap();
    }

    #[test]
    fn cooldown_honors_retry_after_and_separates_open_interest_budget() {
        let store = crate::store::Store::open(test_dir()).unwrap();
        let history = History::default();
        let futures = ("direct".to_owned(), "usd_m");
        let oi = ("direct".to_owned(), "openInterestHist");
        let other_route = ("proxy".to_owned(), "usd_m");
        let mut headers = reqwest::header::HeaderMap::new();
        headers.insert("retry-after", "37".parse().unwrap());
        headers.insert("x-mbx-used-weight-1m", "2350".parse().unwrap());
        history.observe(
            &futures,
            "/fapi/v1/klines",
            reqwest::StatusCode::TOO_MANY_REQUESTS,
            &headers,
            &store,
        );
        assert!(history.check_limit(&futures).unwrap_err().contains("37"));
        assert!(history.check_limit(&oi).is_ok());
        assert!(history.check_limit(&other_route).is_ok());
        history.observe(
            &futures,
            "/fapi/v1/markPriceKlines",
            reqwest::StatusCode::OK,
            &Default::default(),
            &store,
        );
        assert!(history.check_limit(&futures).is_err());
    }
}
