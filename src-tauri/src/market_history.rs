//! 币安公开历史行情。请求只接受已登记的标的身份和受限时间参数。
use crate::{
    alerts::{parse_price, MarketKey, PriceKind},
    market_rest::{self, Budget},
    network::NetworkConfig,
    store::{err, AppResult},
};
use rusqlite::{params, Connection, Transaction, TransactionBehavior};
use serde::Deserialize;
use serde_json::{json, Value};
use std::{
    collections::{BTreeSet, HashMap},
    path::{Path, PathBuf},
    sync::{
        atomic::{AtomicUsize, Ordering},
        Arc, Mutex as StdMutex, OnceLock,
    },
    time::{Duration, Instant},
};
use tokio::sync::{mpsc, Mutex, Semaphore};

const MAX_CANDLE_ROWS: usize = 60_000;
const LONG_CANDLE_RESERVE: usize = 12_000;
const CACHE_READ_WAIT: Duration = Duration::from_millis(150);
const CACHE_WRITE_QUEUE: usize = 16;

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
    disk: Arc<Disk>,
}
impl Default for History {
    fn default() -> Self {
        Self {
            samples: Default::default(),
            slots: Semaphore::new(8),
            background: Semaphore::new(1),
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
            tokio::time::timeout(CACHE_READ_WAIT, self.cached(&store.root, &args, now))
                .await
                .unwrap_or_default()
        };
        if args.cached_only
            || (args.end_time.is_some()
                && disk_read.complete
                && (args.start_time.is_none() || disk_has_every_candle(&disk_read.rows, &args)))
        {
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
        let budget = if interest {
            Budget::OpenInterest
        } else {
            Budget::for_market(&args.key.market)
        };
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
            let background = if args.background {
                Some(self.background.acquire().await.map_err(err)?)
            } else {
                None
            };
            let permit = self.slots.acquire().await.map_err(err)?;
            let bytes =
                market_rest::get(Some(store), config, budget, url.as_str(), 512 * 1024).await?;
            drop(permit);
            drop(background);
            let mut value = parse(
                &args,
                interest,
                serde_json::from_slice(&bytes).map_err(err)?,
            )?;
            if !interest {
                self.remember_rest(
                    &store.root,
                    &args,
                    value["rows"].as_array_mut().unwrap(),
                    source_now,
                );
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
            for row in &mut rows {
                row["closed"] = json!(true);
            }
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

    fn remember_rest(
        &self,
        root: &Path,
        args: &Request,
        rows: &mut [Value],
        source_now: Option<u64>,
    ) {
        mark_rest_candles(rows, source_now);
        if let Some(cutoff) = source_now {
            self.disk.enqueue(CacheWrite::rest(
                root,
                args,
                rows,
                cutoff.saturating_sub(5_000),
            ));
        }
    }

    #[cfg(test)]
    async fn save_rest(&self, root: &Path, args: &Request, rows: &[Value], source_cutoff: u64) {
        assert!(
            self.disk
                .write(CacheWrite::rest(root, args, rows, source_cutoff))
                .await
        );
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

struct CacheWrite {
    root: PathBuf,
    series: String,
    rows: Vec<Value>,
    coverage: Option<(u64, u64)>,
}

impl CacheWrite {
    fn rest(root: &Path, args: &Request, rows: &[Value], source_cutoff: u64) -> Self {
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
        Self {
            root: root.to_path_buf(),
            series: args.series(),
            rows: closed,
            coverage: earliest
                .filter(|lo| *lo <= confirmed_end)
                .map(|lo| (lo, confirmed_end)),
        }
    }
}

fn mark_rest_candles(rows: &mut [Value], sampled_at: Option<u64>) {
    let cutoff = sampled_at.map_or(0, |time| time.saturating_sub(5_000));
    for index in 0..rows.len() {
        let close = rows[index]["closeTime"].as_u64().unwrap();
        let next = rows.get(index + 1).and_then(|row| row["time"].as_u64());
        if close < cutoff || next.is_some_and(|time| time > close) {
            rows[index]["closed"] = json!(true);
        }
    }
}

fn disk_has_every_candle(rows: &[Value], args: &Request) -> bool {
    let (Some(start), Some(end)) = (args.start_time, args.end_time) else {
        return false;
    };
    let step = interval_ms(&args.interval);
    let available = (end - start) / step + 1;
    let count = available.min(u64::from(args.limit));
    let first = if args.key.market == "spot" {
        start
    } else {
        start + (available - count) * step
    };
    count == rows.len() as u64
        && rows
            .iter()
            .enumerate()
            .all(|(index, row)| row["time"].as_u64() == Some(first + index as u64 * step))
}

#[derive(Default)]
struct Disk {
    connection: Arc<Mutex<Option<Connection>>>,
    writes: OnceLock<mpsc::Sender<CacheWrite>>,
    skipped_writes: AtomicUsize,
}

impl Disk {
    fn enqueue(self: &Arc<Self>, job: CacheWrite) {
        if job.rows.is_empty() && job.coverage.is_none() {
            return;
        }
        let queue = self.writes.get_or_init(|| {
            let (sender, mut receiver) = mpsc::channel(CACHE_WRITE_QUEUE);
            let disk = Arc::downgrade(self);
            tokio::spawn(async move {
                while let Some(job) = receiver.recv().await {
                    let Some(disk) = disk.upgrade() else { break };
                    if !disk.write(job).await {
                        disk.report_skipped_write();
                    }
                }
            });
            sender
        });
        if queue.try_send(job).is_err() {
            self.report_skipped_write();
        }
    }

    fn report_skipped_write(&self) {
        let skipped = self
            .skipped_writes
            .fetch_add(1, Ordering::Relaxed)
            .wrapping_add(1);
        if skipped.is_power_of_two() {
            eprintln!("行情缓存写入暂缓，累计 {skipped} 批，可从行情接口补取");
        }
    }

    async fn write(&self, job: CacheWrite) -> bool {
        let CacheWrite {
            root,
            series,
            rows,
            coverage,
        } = job;
        self.task(&root, move |db| {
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
            trim_candle_cache(&tx)?;
            tx.commit()
        }).await.is_some()
    }

    async fn task<T: Send + 'static>(
        &self,
        root: &Path,
        task: impl FnOnce(&mut Connection) -> rusqlite::Result<T> + Send + 'static,
    ) -> Option<T> {
        let path: PathBuf = root.join("market-cache.sqlite");
        // 先异步等锁，读请求超时前尚未进阻塞线程时可直接取消。
        let mut guard = self.connection.clone().lock_owned().await;
        tokio::task::spawn_blocking(move || {
            if guard.is_none() {
                let mut db = Connection::open(path).ok()?;
                db.execute_batch(
                    "PRAGMA journal_mode=WAL; PRAGMA synchronous=NORMAL;
                    PRAGMA max_page_count=16384;
                    CREATE TABLE IF NOT EXISTS candle_cache (
                        series TEXT NOT NULL, time INTEGER NOT NULL, row TEXT NOT NULL,
                        PRIMARY KEY(series,time));
                    DROP INDEX IF EXISTS candle_cache_age;
                    CREATE INDEX IF NOT EXISTS candle_cache_kind
                        ON candle_cache((substr(series,-1) IN ('h','d','w')));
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

fn trim_candle_cache(tx: &Transaction<'_>) -> rusqlite::Result<()> {
    let total: usize = tx.query_row("SELECT count(*) FROM candle_cache", [], |row| row.get(0))?;
    if total <= MAX_CANDLE_ROWS {
        return Ok(());
    }
    let long: usize = tx.query_row(
        "SELECT count(*) FROM candle_cache WHERE (substr(series,-1) IN ('h','d','w'))=1",
        [],
        |row| row.get(0),
    )?;
    let short = total - long;
    // 长周期至少保留自己的份额。任一类有剩余时，把空间让给另一类。
    let keep_long = long.min(LONG_CANDLE_RESERVE.max(MAX_CANDLE_ROWS.saturating_sub(short)));
    let mut remove_rows = tx.prepare_cached(
        "DELETE FROM candle_cache WHERE rowid IN (
            SELECT rowid FROM candle_cache
            WHERE (substr(series,-1) IN ('h','d','w'))=?1 ORDER BY rowid LIMIT ?2
         ) RETURNING series,time",
    )?;
    let mut remove_coverage =
        tx.prepare_cached("DELETE FROM candle_coverage WHERE series=?1 AND lo<=?2 AND hi>=?2")?;
    for (is_long, count) in [
        (false, short - (MAX_CANDLE_ROWS - keep_long)),
        (true, long - keep_long),
    ] {
        if count == 0 {
            continue;
        }
        // 按写入顺序淘汰。日期较早但刚下载的数据也可以留在缓存中。
        let evicted = remove_rows
            .query_map(params![is_long, count], |row| {
                Ok((row.get::<_, String>(0)?, row.get::<_, u64>(1)?))
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        for (series, time) in evicted {
            remove_coverage.execute(params![series, time])?;
        }
    }
    Ok(())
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
            if let Some((root, disk)) = self.cache.get() {
                disk.enqueue(CacheWrite {
                    root: root.clone(),
                    series,
                    rows: vec![row],
                    coverage: None,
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
    fn rest_candle_finality_stays_with_the_cached_sample_across_close() {
        let row = json!({"time":60_000,"closeTime":119_999});
        let mut early = vec![row.clone()];
        mark_rest_candles(&mut early, Some(119_800));
        let cached = (Instant::now(), early.clone());
        assert!(cached.1[0].get("closed").is_none());
        let mut later = vec![row.clone()];
        mark_rest_candles(&mut later, Some(125_500));
        assert_eq!(later[0]["closed"], true);
        assert!(cached.1[0].get("closed").is_none());
        let mut with_successor = vec![row, json!({"time":120_000,"closeTime":179_999})];
        mark_rest_candles(&mut with_successor, None);
        assert_eq!(with_successor[0]["closed"], true);
    }

    #[test]
    fn refill_checks_rows_even_when_the_disk_claims_coverage() {
        let mut args = request(MarketKey::spot("BTCUSDT"));
        args.interval = "1m".into();
        args.start_time = Some(60_000);
        args.end_time = Some(180_000);
        args.limit = 3;
        let head = json!({"time":60_000});
        let missing = json!({"time":120_000});
        let tail = json!({"time":180_000});
        assert!(!disk_has_every_candle(&[head.clone(), tail.clone()], &args));
        assert!(disk_has_every_candle(&[head, missing, tail], &args));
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
    async fn slow_cache_does_not_delay_rest_response_or_accumulate_unbounded_writes() {
        let store = crate::store::Store::open(test_dir()).unwrap();
        let history = History::default();
        let mut request = request(MarketKey::spot("BTCUSDT"));
        request.cached_only = true;
        let mut rows = [json!({"time":300_000, "closeTime":599_999, "close":"100"})];
        let now = 900_000;
        let locked = history.disk.connection.clone().lock_owned().await;

        // 在磁盘仍被占用时，REST 响应可以完成解析并交给调用方。
        history.remember_rest(&store.root, &request, &mut rows, Some(now));
        assert_eq!(rows[0]["closed"], true);
        for _ in 0..CACHE_WRITE_QUEUE {
            history.remember_rest(&store.root, &request, &mut rows, Some(now));
        }
        assert_eq!(history.disk.skipped_writes.load(Ordering::Relaxed), 1);
        let result = tokio::time::timeout(
            Duration::from_secs(1),
            history.get(
                request.clone(),
                &NetworkConfig::Direct,
                false,
                &store,
                Some(now),
            ),
        )
        .await
        .unwrap()
        .unwrap();
        assert_eq!(result["rows"], json!([]));
        drop(locked);

        tokio::time::timeout(Duration::from_secs(3), async {
            loop {
                let cached = history.cached(&store.root, &request, now).await;
                if let Some(saved) = cached.rows.first() {
                    assert_eq!(saved, &rows[0]);
                    break;
                }
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .unwrap();
    }

    #[tokio::test]
    async fn full_minute_cache_keeps_recently_written_daily_pages_and_revokes_evicted_coverage() {
        let root = test_dir();
        let history = History::default();
        let mut minute = request(MarketKey::spot("BTCUSDT"));
        minute.interval = "1m".into();
        let minute_series = minute.series();
        let start = 1_700_000_040_000_u64;
        // 较晚写入的早期分钟线仍然保留，覆盖记录不能只看剩余最早时间。
        history.disk.task(&root, move |db| {
            db.execute(
                "WITH RECURSIVE n(i) AS (VALUES(1) UNION ALL SELECT i+1 FROM n WHERE i<?1)
                 INSERT INTO candle_cache SELECT ?2,?3+i*60000,json_object('time',?3+i*60000) FROM n",
                params![MAX_CANDLE_ROWS-1, minute_series, start],
            )?;
            db.execute(
                "INSERT INTO candle_cache VALUES(?1,?2,json_object('time',?2))",
                params![minute_series, start],
            )?;
            db.execute(
                "INSERT INTO candle_coverage VALUES(?1,?2,?3)",
                params![minute_series, start, start + MAX_CANDLE_ROWS as u64 * 60_000 - 1],
            )?;
            Ok(())
        }).await.unwrap();

        let day = 86_400_000;
        let first = day * 19_000;
        let end = first + day * 500 - 1;
        let rows: Vec<_> = (0..500)
            .map(|i| json!({"time":first+i*day,"closeTime":first+(i+1)*day-1}))
            .collect();
        let mut daily = request(MarketKey::spot("BTCUSDT"));
        daily.interval = "1d".into();
        daily.limit = 500;
        daily.start_time = Some(first);
        daily.end_time = Some(end);
        history.save_rest(&root, &daily, &rows, start).await;

        let cached = history.cached(&root, &daily, start).await;
        assert_eq!(cached.rows.len(), 500);
        assert!(cached.complete && disk_has_every_candle(&cached.rows, &daily));
        minute.start_time = Some(start);
        minute.end_time = Some(start + 119_999);
        let evicted = history.cached(&root, &minute, start).await;
        assert_eq!(evicted.rows[0]["time"], start);
        assert_eq!(evicted.rows.len(), 1);
        assert!(!evicted.complete);
        assert_eq!(
            history
                .disk
                .task(&root, |db| db.query_row(
                    "SELECT count(*) FROM candle_cache",
                    [],
                    |row| row.get::<_, usize>(0)
                ))
                .await,
            Some(MAX_CANDLE_ROWS)
        );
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
            .map(
                |n| json!({"time": n * 300_000, "closeTime": (n + 1) * 300_000 - 1, "closed":true}),
            )
            .collect::<Vec<_>>();
        history
            .save_rest(&store.root, &request, &rows[..2], now)
            .await;

        // 模拟补齐时网络限流，部分缓存只能作为带警告的回退数据。
        market_rest::observe(
            &store,
            &serde_json::to_string(&config).unwrap(),
            Budget::Spot,
            "/api/v3/klines",
            reqwest::StatusCode::TOO_MANY_REQUESTS,
            &Default::default(),
            crate::store::now_ms(),
        )
        .unwrap();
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
        assert_eq!(
            cached.rows,
            [json!({"time":300_000, "closeTime":599_999, "closed":true})]
        );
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
}
