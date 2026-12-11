//! 小图和详情共用的最新 K 线窗口。浏览器提交视图需求，宿主合并推送、缓存和缺口修复。
use super::*;
use crate::{market::Feed, store::Store};
use std::collections::BTreeMap;
use std::sync::{atomic::AtomicU64, Weak};
use tokio::sync::watch;
use tokio_util::sync::CancellationToken;

const MAX_SERIES: usize = 80;
const RETRY: Duration = Duration::from_secs(2);
const HISTORY_BACKOFF: Duration = Duration::from_secs(10);
const REQUEST_MEMORY: Duration = Duration::from_secs(15);
const VIEW_MEMORY: Duration = Duration::from_secs(45);
const NATIVE_DETAIL_ROWS: u16 = 64;

#[derive(Default)]
pub(crate) struct CandleUpdates(StdMutex<HashMap<String, Weak<watch::Sender<u64>>>>);

pub(crate) struct CandleListener {
    _source: Arc<watch::Sender<u64>>,
    receiver: watch::Receiver<u64>,
    urgent: u64,
}

impl CandleUpdates {
    pub(crate) fn listen(&self, request: &ViewRequest) -> AppResult<CandleListener> {
        let mut sources = self.0.lock().map_err(err)?;
        let key = series_id(&request.key, &request.interval);
        let source = if let Some(source) = sources.get(&key).and_then(Weak::upgrade) {
            source
        } else {
            sources.retain(|_, source| source.strong_count() != 0);
            if sources.len() >= MAX_SERIES {
                return Err("BUSY: 等待更新的图表序列过多".into());
            }
            let source = Arc::new(watch::channel(0).0);
            sources.insert(key, Arc::downgrade(&source));
            source
        };
        let mut receiver = source.subscribe();
        let urgent = *receiver.borrow_and_update();
        Ok(CandleListener {
            _source: source,
            receiver,
            urgent,
        })
    }

    pub(super) fn publish(&self, series: &str, urgent: bool) {
        let source = self
            .0
            .lock()
            .ok()
            .and_then(|sources| sources.get(series)?.upgrade());
        if let Some(source) = source {
            source.send_modify(|version| *version = version.wrapping_add(u64::from(urgent)));
        }
    }

    pub(crate) fn connection_changed(&self) {
        if let Ok(sources) = self.0.lock() {
            for source in sources.values().filter_map(Weak::upgrade) {
                source.send_modify(|version| *version = version.wrapping_add(1));
            }
        }
    }
}

impl CandleListener {
    pub(crate) async fn changed(mut self, earliest_live: tokio::time::Instant) {
        let live = tokio::time::sleep_until(earliest_live);
        tokio::pin!(live);
        let mut pending = false;
        loop {
            tokio::select! {
                _ = &mut live, if pending => return,
                update = self.receiver.changed() => {
                    if update.is_err() || *self.receiver.borrow_and_update() != self.urgent {
                        return;
                    }
                    pending = true;
                }
            }
        }
    }
}

#[derive(Default)]
pub(crate) struct ViewWaits(StdMutex<HashMap<String, (u64, Arc<CancellationToken>)>>);

pub(crate) struct ViewWait<'a> {
    waits: &'a ViewWaits,
    owner: &'a str,
    cancel: Arc<CancellationToken>,
}

impl ViewWaits {
    pub(crate) fn begin<'a>(&'a self, owner: &'a str, id: u64) -> AppResult<ViewWait<'a>> {
        let mut entries = self.0.lock().map_err(err)?;
        let cancel = Arc::new(CancellationToken::new());
        if entries.get(owner).is_some_and(|(current, _)| *current > id) {
            cancel.cancel();
        } else if let Some((_, previous)) = entries.insert(owner.into(), (id, cancel.clone())) {
            previous.cancel();
        }
        Ok(ViewWait {
            waits: self,
            owner,
            cancel,
        })
    }

    pub(crate) fn cancel(&self, owner: &str, id: Option<u64>) -> AppResult<()> {
        let mut entries = self.0.lock().map_err(err)?;
        if entries
            .get(owner)
            .is_some_and(|(active, _)| id.is_none_or(|id| id == *active))
        {
            if let Some((_, cancel)) = entries.remove(owner) {
                cancel.cancel();
            }
        }
        Ok(())
    }

    pub(crate) fn retain(&self, active: impl Fn(&str) -> bool) {
        if let Ok(mut entries) = self.0.lock() {
            entries.retain(|owner, (_, cancel)| {
                let keep = active(owner);
                if !keep {
                    cancel.cancel();
                }
                keep
            });
        }
    }
}

impl ViewWait<'_> {
    pub(crate) async fn cancelled(&self) {
        self.cancel.cancelled().await;
    }
}

impl Drop for ViewWait<'_> {
    fn drop(&mut self) {
        if let Ok(mut entries) = self.waits.0.lock() {
            if entries
                .get(self.owner)
                .is_some_and(|(_, cancel)| Arc::ptr_eq(cancel, &self.cancel))
            {
                entries.remove(self.owner);
            }
        }
    }
}

#[derive(Clone, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct ViewRequest {
    pub key: MarketKey,
    pub interval: String,
    pub limit: u16,
    pub known_revision: Option<u64>,
    #[serde(default)]
    pub tail_updates: bool,
}

impl ViewRequest {
    pub(crate) fn step_ms(&self) -> u64 {
        interval_ms(&self.interval)
    }

    pub(crate) fn validate(&self) -> AppResult<()> {
        if !matches!(
            self.interval.as_str(),
            "1m" | "5m" | "15m" | "30m" | "1h" | "4h" | "1d"
        ) {
            return Err("INVALID_ARGUMENT: 图表视图周期无效".into());
        }
        self.request().url(false).map(|_| ())
    }

    fn request(&self) -> Request {
        Request {
            key: self.key.clone(),
            interval: self.interval.clone(),
            limit: self.limit,
            start_time: None,
            end_time: None,
            cached_only: false,
            background: false,
        }
    }
}

pub(super) struct Views {
    entries: StdMutex<HashMap<String, View>>,
    next_revision: AtomicU64,
    background: Semaphore,
}

impl Default for Views {
    fn default() -> Self {
        Self {
            entries: Default::default(),
            next_revision: AtomicU64::new(0),
            background: Semaphore::new(4),
        }
    }
}

impl Views {
    pub(super) fn reserve_transport_retry(&self, id: &str, repair: ViewRepair, step: u64) -> bool {
        let Ok(mut views) = self.entries.lock() else {
            return false;
        };
        let Some(view) = views.get_mut(id).filter(|view| {
            view.loading
                && view.created_revision == repair.revision
                && view.generation == Some(repair.generation)
                && view.transport_retry_generation != Some(repair.generation)
        }) else {
            return false;
        };
        let (first, last) = repair.missing;
        if (first..=last).step_by(step as usize).all(|open| {
            view.rows
                .get(&open)
                .is_some_and(|row| row.data["closed"] == true)
        }) {
            return false;
        }
        view.transport_retry_generation = Some(repair.generation);
        true
    }
}

struct ViewRow {
    data: Value,
    revision: u64,
}

struct View {
    rows: BTreeMap<u64, ViewRow>,
    touched: Instant,
    refresh_at: Instant,
    created_revision: u64,
    revision: u64,
    generation: Option<u64>,
    last_event_time: Option<u64>,
    cache_limit: u16,
    row_limit: u16,
    row_limit_until: Instant,
    loading: bool,
    requested_limit: u16,
    transport_retry_generation: Option<u64>,
    warning: Option<String>,
}

impl View {
    fn new(now: Instant, sequence: &AtomicU64) -> Self {
        let revision = sequence.fetch_add(1, Ordering::Relaxed) + 1;
        Self {
            rows: BTreeMap::new(),
            touched: now,
            refresh_at: now,
            created_revision: revision,
            revision,
            generation: None,
            last_event_time: None,
            cache_limit: 0,
            row_limit: 0,
            row_limit_until: now,
            loading: false,
            requested_limit: 0,
            transport_retry_generation: None,
            warning: None,
        }
    }

    fn merge(&mut self, rows: impl IntoIterator<Item = Value>, sequence: &AtomicU64) {
        let mut revision = None;
        for row in rows {
            let Some(time) = row["time"].as_u64() else {
                continue;
            };
            let merged = if let Some(old) = self.rows.get(&time) {
                let merged = merge_row(&old.data, &row);
                if old.data == merged {
                    continue;
                }
                merged
            } else {
                row
            };
            let version =
                *revision.get_or_insert_with(|| sequence.fetch_add(1, Ordering::Relaxed) + 1);
            self.rows.insert(
                time,
                ViewRow {
                    data: merged,
                    revision: version,
                },
            );
        }
        if self.trim_rows() {
            revision.get_or_insert_with(|| sequence.fetch_add(1, Ordering::Relaxed) + 1);
        }
        if let Some(revision) = revision {
            self.revision = revision;
        }
    }

    fn trim_rows(&mut self) -> bool {
        let before = self.rows.len();
        while self.rows.len() > usize::from(self.row_limit) {
            self.rows.pop_first();
        }
        before != self.rows.len()
    }

    fn visit(&mut self, limit: u16, now: Instant, sequence: &AtomicU64) {
        self.touched = now;
        if limit >= self.row_limit || now >= self.row_limit_until {
            self.row_limit = limit;
            self.row_limit_until = now + REQUEST_MEMORY;
            self.cache_limit = self.cache_limit.min(limit);
            self.requested_limit = self.requested_limit.min(limit);
        }
        if self.trim_rows() {
            self.revision = sequence.fetch_add(1, Ordering::Relaxed) + 1;
        }
    }

    fn reserve_close_retry(&mut self, created: u64, deadline: Instant, open: u64) -> bool {
        if self.created_revision != created
            || self.loading
            || self.refresh_at != deadline
            || self
                .rows
                .get(&open)
                .is_some_and(|row| row.data["closed"] == true)
        {
            return false;
        }
        self.loading = true;
        true
    }
}

fn merge_row(previous: &Value, next: &Value) -> Value {
    if previous["closed"] == true && next["closed"] != true {
        return previous.clone();
    }
    if next["closed"] == true {
        return next.clone();
    }
    let price = |row: &Value, field: &str| row[field].as_str().and_then(|v| parse_price(v).ok());
    let previous_volume = previous["volume"]
        .as_str()
        .and_then(|v| parse_price(v).ok());
    let next_volume = next["volume"].as_str().and_then(|v| parse_price(v).ok());
    let older =
        previous_volume.is_some() && next_volume < previous_volume && next["volume"].is_string();
    let (mut current, other) = if older {
        (previous.clone(), next)
    } else {
        (next.clone(), previous)
    };
    if price(&current, "open") == price(other, "open") {
        if price(other, "high") > price(&current, "high") {
            current["high"] = other["high"].clone();
        }
        if price(other, "low") < price(&current, "low") {
            current["low"] = other["low"].clone();
        }
    }
    current
}

// 唯一依据是交易所开盘时间与收盘状态。未收盘的当前周期由推送或定时快照更新。
fn missing_closed(
    rows: &BTreeMap<u64, ViewRow>,
    now: u64,
    step: u64,
    limit: u16,
) -> Option<(u64, u64)> {
    let current = now / step * step;
    let first = current.saturating_sub(step * u64::from(limit.saturating_sub(1)));
    let mut missing = (first..current)
        .step_by(step as usize)
        .filter(|time| rows.get(time).is_none_or(|row| row.data["closed"] != true));
    let start = missing.next()?;
    Some((start, missing.last().unwrap_or(start)))
}

fn newest_closing_gap(
    gap: Option<(u64, u64)>,
    source_now: Option<u64>,
    step: u64,
) -> Option<ClosingGap> {
    let current = source_now? / step * step;
    let (_, open) = gap?;
    (open.saturating_add(step) == current).then_some(ClosingGap {
        open,
        confirm_at: current.saturating_add(REST_CLOSE_GRACE_MS),
    })
}

fn retry_after_close(
    gap: ClosingGap,
    rows: &BTreeMap<u64, ViewRow>,
    requested_at: Option<u64>,
    source_now: Option<u64>,
) -> Option<Duration> {
    let source_now = source_now?;
    (requested_at? < gap.confirm_at
        && rows
            .get(&gap.open)
            .is_none_or(|row| row.data["closed"] != true))
    .then(|| Duration::from_millis(gap.confirm_at.saturating_sub(source_now).max(150)))
}

fn retry_failed_request(
    error: &str,
    previous_generation: u64,
    active_generation: Option<u64>,
    ordinary_delay: Duration,
) -> Duration {
    if error.contains("RATE_LIMITED") {
        HISTORY_BACKOFF
    } else if active_generation.is_some_and(|active| active > previous_generation) {
        Duration::ZERO
    } else {
        ordinary_delay
    }
}

fn warning_retry_at(
    gap: ClosingGap,
    now: Instant,
    source_now: Option<u64>,
    warning: Option<&str>,
) -> Option<Instant> {
    let utc = source_now?;
    (utc < gap.confirm_at && warning.is_some_and(|warning| !warning.contains("RATE_LIMITED")))
        .then(|| now + Duration::from_millis(gap.confirm_at - utc))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn candle_wait_only_wakes_for_its_series_and_delivers_confirmations_promptly() {
        let updates = CandleUpdates::default();
        let request = ViewRequest {
            key: MarketKey::spot("BTCUSDT"),
            interval: "1m".into(),
            limit: 3,
            known_revision: None,
            tail_updates: false,
        };
        let listener = updates.listen(&request).unwrap();
        let series = series_id(&request.key, &request.interval);
        let other = series_id(&request.key, "5m");
        updates.publish(&other, true);
        updates.publish(&series, false);
        let next = listener.changed(tokio::time::Instant::now() + Duration::from_secs(10));
        tokio::pin!(next);
        assert!(tokio::time::timeout(Duration::from_millis(10), &mut next)
            .await
            .is_err());
        updates.publish(&series, true);
        tokio::time::timeout(Duration::from_secs(1), next)
            .await
            .unwrap();
    }

    #[test]
    fn candle_wait_replacement_and_cancellation_are_local_to_one_session() {
        let waits = ViewWaits::default();
        let first = waits.begin("panel", 1).unwrap();
        let desktop = waits.begin("desktop", 1).unwrap();
        let replacement = waits.begin("panel", 2).unwrap();
        assert!(first.cancel.is_cancelled());
        let late = waits.begin("panel", 1).unwrap();
        assert!(late.cancel.is_cancelled());
        drop(first);
        waits.cancel("panel", Some(1)).unwrap();
        assert!(!replacement.cancel.is_cancelled());
        waits.cancel("panel", Some(2)).unwrap();
        assert!(replacement.cancel.is_cancelled());
        assert!(!desktop.cancel.is_cancelled());
    }

    #[test]
    fn idle_detail_keeps_only_preview_rows_and_preserves_active_windows() {
        let history = History::default();
        let now = Instant::now();
        let sequence = &history.views.next_revision;
        let populated = |touched| {
            let mut view = View::new(touched, sequence);
            view.visit(499, touched, sequence);
            view.requested_limit = 499;
            view.cache_limit = 499;
            view.merge(
                (1..=499).map(|time| json!({"time":time,"close":"100"})),
                sequence,
            );
            view
        };
        let mut loading = populated(now);
        loading.loading = true;
        history.views.entries.lock().unwrap().extend([
            ("idle".to_owned(), populated(now)),
            ("loading".to_owned(), loading),
            (
                "active".to_owned(),
                populated(now + REQUEST_MEMORY - Duration::from_secs(1)),
            ),
        ]);

        history
            .trim_idle_views(now + REQUEST_MEMORY - Duration::from_millis(1))
            .unwrap();
        let before = history.views.entries.lock().unwrap()["idle"].revision;
        history.trim_idle_views(now + REQUEST_MEMORY).unwrap();
        {
            let views = history.views.entries.lock().unwrap();
            let idle = &views["idle"];
            assert_eq!(idle.rows.len(), 64);
            assert_eq!(
                idle.rows.first_key_value().map(|(time, _)| *time),
                Some(436)
            );
            assert_eq!(idle.cache_limit, 64);
            assert_eq!(idle.requested_limit, 499);
            assert!(idle.revision > before);
            assert_eq!(views["loading"].rows.len(), 499);
            assert_eq!(views["active"].rows.len(), 499);
        }
        history.trim_idle_views(now + VIEW_MEMORY).unwrap();
        let views = history.views.entries.lock().unwrap();
        assert!(!views.contains_key("idle"));
        assert_eq!(views["loading"].rows.len(), 499);
    }

    #[test]
    fn frame_trend_uses_current_generation_and_keeps_confirmed_candles() {
        let history = History::default();
        let (feed, _, _, _) = Feed::for_market(NetworkConfig::Direct, "spot");
        let request = ViewRequest {
            key: MarketKey::spot("BTCUSDT"),
            interval: "1m".into(),
            limit: 3,
            known_revision: None,
            tail_updates: false,
        };
        let candle = |time, close, closed| json!({"time":time,"close":close,"closed":closed});
        let mut view = View::new(Instant::now(), &history.views.next_revision);
        view.visit(3, Instant::now(), &history.views.next_revision);
        view.merge(
            [
                candle(1, "101", true),
                candle(2, "102", true),
                candle(3, "103", true),
            ],
            &history.views.next_revision,
        );
        history
            .views
            .entries
            .lock()
            .unwrap()
            .insert(request.request().series(), view);
        feed.candles.state.lock().unwrap().rows.insert(
            "btcusdt@kline_1m".into(),
            vec![
                LiveRow {
                    event_time: 3,
                    generation: 2,
                    row: candle(3, "11", false),
                },
                LiveRow {
                    event_time: 4,
                    generation: 2,
                    row: candle(4, "104", false),
                },
                LiveRow {
                    event_time: 5,
                    generation: 1,
                    row: candle(5, "12", false),
                },
            ],
        );
        assert_eq!(
            history.trend_points(&feed, &request, Some(2)).unwrap(),
            [(2, 102.), (3, 103.), (4, 104.)]
        );
        assert_eq!(
            history.trend_points(&feed, &request, None).unwrap(),
            [(1, 101.), (2, 102.), (3, 103.)]
        );
    }

    #[test]
    fn short_warm_window_releases_the_larger_history_after_the_last_request() {
        let now = Instant::now();
        let revision = AtomicU64::new(0);
        let mut view = View::new(now, &revision);
        view.visit(5, now, &revision);
        view.cache_limit = 5;
        view.requested_limit = 5;
        view.merge(
            (1..=5).map(|time| json!({"time":time,"closed":true})),
            &revision,
        );

        view.visit(2, now + Duration::from_secs(1), &revision);
        assert_eq!(view.rows.len(), 5);
        view.visit(2, now + REQUEST_MEMORY, &revision);
        assert_eq!(view.rows.keys().copied().collect::<Vec<_>>(), [4, 5]);
        assert_eq!(view.cache_limit, 2);
        assert_eq!(view.requested_limit, 2);
    }

    #[test]
    fn a_view_update_only_sends_the_changed_suffix_and_preserves_window_boundary() {
        let now = Instant::now();
        let sequence = AtomicU64::default();
        let mut view = View::new(now, &sequence);
        view.visit(5, now, &sequence);
        let candle = |time, close| json!({"time":time,"close":close,"closed":true});
        view.merge((1..=5).map(|time| candle(time, "100")), &sequence);
        let mut request = ViewRequest {
            key: MarketKey::spot("BTCUSDT"),
            interval: "1m".into(),
            limit: 5,
            known_revision: None,
            tail_updates: true,
        };
        assert_eq!(
            view_snapshot(&view, &request, true, None, false)["rows"]
                .as_array()
                .unwrap()
                .len(),
            5
        );
        let complete_revision = view.revision;
        request.known_revision = Some(complete_revision);
        assert!(view_snapshot(&view, &request, true, None, false)["rows"].is_null());
        view.merge([candle(6, "101")], &sequence);
        let tail = view_snapshot(&view, &request, true, None, false);
        assert_eq!(tail["windowStart"], 2);
        assert_eq!(tail["rows"], json!([candle(6, "101")]));

        request.known_revision = Some(view.revision);
        view.merge([candle(4, "99")], &sequence);
        let corrected = view_snapshot(&view, &request, true, None, false);
        assert_eq!(
            corrected["rows"],
            json!([candle(4, "99"), candle(5, "100"), candle(6, "101")])
        );
        request.known_revision = Some(view.revision);
        view.visit(2, now + REQUEST_MEMORY, &sequence);
        request.limit = 2;
        let trimmed = view_snapshot(&view, &request, true, None, false);
        assert_eq!(trimmed["windowStart"], 5);
        assert_eq!(trimmed["rows"], json!([]));

        let mut recreated = View::new(now, &sequence);
        recreated.visit(2, now, &sequence);
        recreated.merge([candle(8, "102"), candle(9, "103")], &sequence);
        let reopened = view_snapshot(&recreated, &request, true, None, false);
        assert!(reopened["windowStart"].is_null());
        assert_eq!(
            reopened["rows"],
            json!([candle(8, "102"), candle(9, "103")])
        );
    }

    fn row(closed: bool) -> ViewRow {
        ViewRow {
            data: json!({"closed": closed}),
            revision: 0,
        }
    }

    #[test]
    fn latest_window_reports_missed_and_unconfirmed_closed_candles() {
        let step = 60_000;
        let mut rows = BTreeMap::from([
            (step, row(true)),
            (2 * step, row(false)),
            (4 * step, row(true)),
            (5 * step, row(false)),
        ]);
        assert_eq!(
            missing_closed(&rows, 5 * step + 30, step, 5),
            Some((2 * step, 3 * step))
        );
        rows.insert(2 * step, row(true));
        rows.insert(3 * step, row(true));
        assert_eq!(missing_closed(&rows, 5 * step + 30, step, 5), None);
    }

    #[test]
    fn recent_provisional_close_retries_at_the_confirmation_time() {
        let gap = newest_closing_gap(Some((0, 60_000)), Some(122_000), 60_000).unwrap();
        let mut rows = BTreeMap::from([(60_000, row(false))]);
        assert_eq!(
            retry_after_close(gap, &rows, Some(122_000), Some(123_000)),
            Some(Duration::from_secs(2))
        );
        assert_eq!(
            retry_after_close(gap, &rows, Some(122_000), Some(126_000)),
            Some(Duration::from_millis(150))
        );
        assert_eq!(
            retry_after_close(gap, &rows, Some(125_000), Some(126_000)),
            None
        );
        rows.insert(60_000, row(true));
        assert_eq!(
            retry_after_close(gap, &rows, Some(122_000), Some(123_000)),
            None
        );
        assert!(newest_closing_gap(Some((0, 0)), Some(122_000), 60_000).is_none());
    }

    #[test]
    fn close_retry_only_reserves_current_window_and_unconfirmed_row() {
        let sequence = AtomicU64::new(0);
        let now = Instant::now();
        let deadline = now + Duration::from_secs(2);
        let mut view = View::new(now, &sequence);
        view.refresh_at = deadline;
        let created = view.created_revision;
        assert!(!view.reserve_close_retry(created + 1, deadline, 60_000));
        assert!(!view.reserve_close_retry(created, now, 60_000));
        view.rows.insert(60_000, row(true));
        assert!(!view.reserve_close_retry(created, deadline, 60_000));
        view.rows.insert(60_000, row(false));
        assert!(view.reserve_close_retry(created, deadline, 60_000));
        assert!(!view.reserve_close_retry(created, deadline, 60_000));
    }

    #[test]
    fn recovered_generation_does_not_inherit_an_old_network_failure_delay() {
        assert_eq!(
            retry_failed_request("网络超时", 7, Some(8), HISTORY_BACKOFF),
            Duration::ZERO
        );
        assert_eq!(retry_failed_request("网络超时", 8, Some(8), RETRY), RETRY);
        assert_eq!(
            retry_failed_request("RATE_LIMITED: 限频", 7, Some(8), RETRY),
            HISTORY_BACKOFF
        );
    }

    #[tokio::test]
    async fn gap_fetch_coalesces_a_transport_retry_and_respects_rate_limits() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};

        for rate_limited in [false, true] {
            let key = MarketKey::binance("SOLUSDT", PriceKind::Last);
            let (feed, _) = Feed::for_display(NetworkConfig::Direct, "usd_m");
            feed.generation.store(7, Ordering::Release);
            {
                let mut state = feed.state.lock().unwrap();
                state.status = "connected".into();
                state.generation = 7;
            }
            let store = Store::open(
                std::env::temp_dir()
                    .join(format!("souldesk-gap-recovery-{}", uuid::Uuid::new_v4())),
            )
            .unwrap();
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let history = History::default();
            history.set_isolation_origin(&format!("http://{}", listener.local_addr().unwrap()));
            let requests = Arc::new(AtomicU64::new(0));
            let observed = requests.clone();
            let server = tokio::spawn(async move {
                loop {
                    let (mut stream, _) = listener.accept().await.unwrap();
                    let mut request = Vec::new();
                    while !request.ends_with(b"\r\n\r\n") {
                        request.push(stream.read_u8().await.unwrap());
                    }
                    let count = observed.fetch_add(1, Ordering::SeqCst);
                    if count == 0 {
                        if rate_limited {
                            stream
                                .write_all(b"HTTP/1.1 429 Too Many Requests\r\nRetry-After: 30\r\nContent-Length: 0\r\nConnection: close\r\n\r\n")
                                .await
                                .unwrap();
                        }
                        continue;
                    }
                    let body = r#"[[60000,"1","3","1","2","5",119999]]"#;
                    stream
                        .write_all(
                            format!(
                                "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                                body.len()
                            )
                            .as_bytes(),
                        )
                        .await
                        .unwrap();
                }
            });
            let args = Request {
                key,
                interval: "1m".into(),
                limit: 1,
                start_time: Some(60_000),
                end_time: Some(60_000),
                cached_only: false,
                background: false,
            };
            let id = args.series();
            let mut view = View::new(Instant::now(), &history.views.next_revision);
            view.loading = true;
            view.generation = Some(7);
            let repair = ViewRepair {
                generation: 7,
                revision: view.created_revision,
                missing: (60_000, 60_000),
            };
            history
                .views
                .entries
                .lock()
                .unwrap()
                .insert(id.clone(), view);
            let config = NetworkConfig::Direct;
            let request = || {
                history.get_with_view(
                    args.clone(),
                    &config,
                    false,
                    &store,
                    Some(240_000),
                    Some(ViewFetch {
                        feed: &feed,
                        closing_gap: None,
                        repair: Some(repair),
                    }),
                )
            };
            let (first, second) = tokio::time::timeout(Duration::from_secs(2), async {
                tokio::join!(request(), request())
            })
            .await
            .unwrap();
            if rate_limited {
                assert!(first.unwrap_err().starts_with("RATE_LIMITED:"));
                assert!(second.unwrap_err().starts_with("RATE_LIMITED:"));
                assert_eq!(requests.load(Ordering::SeqCst), 1);
            } else {
                let first = first.unwrap();
                assert_eq!(first["rows"][0]["closed"], true);
                assert_eq!(first, second.unwrap());
                assert_eq!(requests.load(Ordering::SeqCst), 2);
                assert!(!history.views.reserve_transport_retry(&id, repair, 60_000));
            }
            server.abort();
        }
    }

    #[test]
    fn closing_boundary_can_advance_a_failed_request_once() {
        let gap = ClosingGap {
            open: 60_000,
            confirm_at: 125_000,
        };
        let now = Instant::now();
        assert_eq!(
            warning_retry_at(gap, now, Some(122_000), Some("网络不可用")),
            Some(now + Duration::from_secs(3))
        );
        assert_eq!(
            warning_retry_at(gap, now, Some(125_000), Some("网络不可用")),
            None
        );
        assert_eq!(
            warning_retry_at(gap, now, Some(122_000), Some("RATE_LIMITED")),
            None
        );
    }

    #[test]
    fn late_provisional_snapshots_preserve_close_volume_and_observed_extremes() {
        let new = json!({"open":"100","high":"110","low":"95","close":"106","volume":"10","closed":false});
        let old = json!({"open":"100","high":"105","low":"91","close":"91","volume":"3"});
        let merged = merge_row(&new, &old);
        assert_eq!(merged["close"], "106");
        assert_eq!(merged["volume"], "10");
        assert_eq!(merged["low"], "91");
        let closed =
            json!({"open":"100","high":"110","low":"95","close":"108","volume":"11","closed":true});
        assert_eq!(merge_row(&merged, &closed), closed);
        assert_eq!(merge_row(&closed, &old), closed);
    }
}

impl History {
    pub(crate) fn trim_idle_views(&self, now: Instant) -> AppResult<()> {
        self.views.entries.lock().map_err(err)?.retain(|_, view| {
            let idle = now.saturating_duration_since(view.touched);
            if view.loading {
                return true;
            }
            if idle >= VIEW_MEMORY {
                return false;
            }
            if idle >= REQUEST_MEMORY && view.row_limit > NATIVE_DETAIL_ROWS {
                // 保留原生首帧所需的尾窗。重开可从磁盘扩回，已请求范围仍然有效。
                view.row_limit = NATIVE_DETAIL_ROWS;
                view.cache_limit = view.cache_limit.min(view.row_limit);
                if view.trim_rows() {
                    view.revision = self.views.next_revision.fetch_add(1, Ordering::Relaxed) + 1;
                }
            }
            true
        });
        Ok(())
    }

    pub(crate) fn isolated_view_rows(&self, key: &MarketKey, interval: &str) -> AppResult<usize> {
        let views = self.views.entries.lock().map_err(err)?;
        Ok(views
            .get(&series_id(key, interval))
            .map_or(0, |view| view.rows.len()))
    }

    pub(crate) fn first_view(
        &self,
        feed: &Feed,
        request: &ViewRequest,
    ) -> AppResult<Option<Value>> {
        let connected = feed.state.lock().map_err(err)?.status == "connected";
        let source_now = feed.source_now();
        let args = request.request();
        let views = self.views.entries.lock().map_err(err)?;
        Ok(views
            .get(&args.series())
            .filter(|view| !view.rows.is_empty())
            .map(|view| {
                let gap = missing_closed(
                    &view.rows,
                    source_now.unwrap_or_else(crate::store::now_ms),
                    interval_ms(&args.interval),
                    args.limit,
                );
                view_snapshot(view, request, connected, source_now, gap.is_some())
            }))
    }

    pub(crate) fn trend_points(
        &self,
        feed: &Feed,
        request: &ViewRequest,
        generation: Option<u64>,
    ) -> AppResult<Vec<(u64, f64)>> {
        self.frame_points(
            feed,
            request,
            generation,
            usize::from(request.limit),
            |row| frame_price(row, "close"),
        )
    }

    pub(crate) fn frame_candles(
        &self,
        feed: &Feed,
        request: &ViewRequest,
        generation: Option<u64>,
    ) -> AppResult<Vec<(u64, [f64; 4])>> {
        self.frame_points(
            feed,
            request,
            generation,
            usize::from(request.limit.min(NATIVE_DETAIL_ROWS)),
            |row| {
                Some([
                    frame_price(row, "open")?,
                    frame_price(row, "high")?,
                    frame_price(row, "low")?,
                    frame_price(row, "close")?,
                ])
            },
        )
    }

    fn frame_points<T>(
        &self,
        feed: &Feed,
        request: &ViewRequest,
        generation: Option<u64>,
        limit: usize,
        project: impl Fn(&Value) -> Option<T>,
    ) -> AppResult<Vec<(u64, T)>> {
        let live = generation
            .filter(|_| request.key.price_kind == PriceKind::Last)
            .map(|_| feed.candles.state.lock().map_err(err))
            .transpose()?;
        let key = series_id(&request.key, &request.interval);
        let views = self.views.entries.lock().map_err(err)?;
        let view = views.get(&key);
        let mut points = view
            .into_iter()
            .flat_map(|view| {
                view.rows
                    .iter()
                    .skip(view.rows.len().saturating_sub(limit))
                    .filter_map(|(time, row)| Some((*time, project(&row.data)?)))
            })
            .collect::<Vec<_>>();
        // 推送用只读投影覆盖当前周期。历史窗口继续由共用视图合并和补齐。
        if let Some(live) = live {
            let stream = format!(
                "{}@kline_{}",
                request.key.symbol.to_lowercase(),
                request.interval
            );
            for row in live
                .rows
                .get(&stream)
                .into_iter()
                .flatten()
                .filter(|row| generation == Some(row.generation))
            {
                let Some(time) = row.row["time"].as_u64() else {
                    continue;
                };
                let point = view.and_then(|view| view.rows.get(&time)).map_or_else(
                    || project(&row.row),
                    |previous| project(&merge_row(&previous.data, &row.row)),
                );
                if let Some(point) = point {
                    match points.binary_search_by_key(&time, |point| point.0) {
                        Ok(index) => points[index].1 = point,
                        Err(index) => points.insert(index, (time, point)),
                    }
                }
            }
        }
        points.drain(..points.len().saturating_sub(limit));
        Ok(points)
    }

    pub(crate) async fn view(
        self: &Arc<Self>,
        store: Arc<Store>,
        feed: Arc<Feed>,
        token: Option<&str>,
        request: ViewRequest,
        known_instrument: bool,
        foreground: bool,
    ) -> AppResult<Value> {
        let mut args = request.request();
        let id = args.series();
        let now = Instant::now();
        let (generation, connected, handshaking) = {
            let feed = feed.state.lock().map_err(err)?;
            (
                feed.generation,
                feed.status == "connected",
                feed.status == "connecting",
            )
        };
        let source_now = feed.source_now();
        let utc = source_now.unwrap_or_else(crate::store::now_ms);
        let step = interval_ms(&args.interval);
        let needs_cache = {
            let mut entries = self.views.entries.lock().map_err(err)?;
            if entries.len() >= MAX_SERIES && !entries.contains_key(&id) {
                let victim = entries
                    .iter()
                    .filter(|(_, view)| !view.loading)
                    .min_by_key(|(_, view)| view.touched)
                    .map(|(key, _)| key.clone())
                    .ok_or("BUSY: 图表请求较多，请稍后重试")?;
                entries.remove(&victim);
            }
            let view = entries
                .entry(id.clone())
                .or_insert_with(|| View::new(now, &self.views.next_revision));
            view.visit(args.limit, now, &self.views.next_revision);
            view.cache_limit < args.limit
        };
        let cached = if needs_cache {
            tokio::time::timeout(CACHE_READ_WAIT, self.cached(&store.root, &args, utc))
                .await
                .ok()
        } else {
            None
        };
        let live = if known_instrument && args.key.price_kind == PriceKind::Last {
            let live = LiveRequest {
                key: args.key.clone(),
                interval: args.interval.clone(),
                release: false,
            };
            if let Some(token) = token {
                self.live(
                    &store.root,
                    &feed.candles,
                    &format!("{token}#{id}"),
                    live,
                    generation,
                    connected,
                )
                .ok()
            } else {
                let _ = feed
                    .candles
                    .cache
                    .set((store.root.clone(), self.disk.clone()));
                feed.candles
                    .warm_snapshot(&live.stream(), generation, connected)
                    .ok()
            }
        } else {
            None
        };
        let mut entries = self.views.entries.lock().map_err(err)?;
        let view = entries.get_mut(&id).ok_or("BUSY: 图表窗口已回收，请重试")?;
        if let Some(cached) = cached {
            if view.cache_limit < args.limit {
                view.merge(cached.rows, &self.views.next_revision);
                view.cache_limit = args.limit.min(view.row_limit);
            }
        }
        if connected && view.generation != Some(generation) {
            view.refresh_at = now;
            view.last_event_time = None;
            view.generation = Some(generation);
        }
        if let Some(live) = live {
            let event = live["eventTime"].as_u64();
            if event.is_some() && event > view.last_event_time {
                view.last_event_time = event;
                if let Some(rows) = live["rows"].as_array() {
                    view.merge(rows.iter().cloned(), &self.views.next_revision);
                }
            }
        }
        let gap = missing_closed(&view.rows, utc, step, args.limit);
        let closing_gap = newest_closing_gap(gap, source_now, step);
        if let Some(retry_at) = closing_gap
            .and_then(|gap| warning_retry_at(gap, now, source_now, view.warning.as_deref()))
        {
            // 旧网络错误可以提前等到收盘确认。本次确认失败后，恢复正常退避。
            view.refresh_at = view.refresh_at.min(retry_at);
        }
        let live_fresh = view
            .last_event_time
            .is_some_and(|event| utc.saturating_sub(event) < 60_000);
        let larger_window = args.limit > view.requested_limit;
        if known_instrument
            && (token.is_some() || connected || (handshaking && source_now.is_some()))
            && !view.loading
            && (larger_window
                || (now >= view.refresh_at && (gap.is_some() || !live_fresh || !connected)))
        {
            view.loading = true;
            view.requested_limit = view.requested_limit.max(args.limit);
            let mut repair = None;
            if let Some((start, end)) = gap.filter(|_| !larger_window && !view.rows.is_empty()) {
                // 连同当前周期一起校对，避免补完历史后还要再请求一遍当前蜡烛。
                args.start_time = Some(start);
                let current = utc / step * step;
                let through = if end.saturating_add(step) >= current {
                    current
                } else {
                    end
                };
                args.end_time = Some(through);
                args.limit =
                    ((through.saturating_sub(start) / step + 1).min(u64::from(args.limit))) as u16;
                if connected && view.transport_retry_generation != Some(generation) {
                    repair = Some(ViewRepair {
                        generation,
                        revision: view.created_revision,
                        missing: (start, end),
                    });
                }
            }
            let history = self.clone();
            let id = id.clone();
            let network = feed.desired.borrow().network.clone();
            let created = view.created_revision;
            let preparing_detail = token.is_none() && foreground;
            tokio::spawn(async move {
                let mut source_now = source_now;
                let mut generation = generation;
                for confirmation in [false, true] {
                    history.trace(&store, || {
                        json!({"event":"view-request","series":id,"gap":gap,
                        "start":args.start_time,"end":args.end_time,"generation":generation,
                        "connected":connected,"closeConfirmation":confirmation,
                        "preparingDetail":preparing_detail})
                    });
                    // 确认收盘的等待期间归还请求额度。
                    let result = {
                        let _background = if foreground {
                            None
                        } else {
                            history.views.background.acquire().await.ok()
                        };
                        history
                            .get_with_view(
                                args.clone(),
                                &network,
                                false,
                                &store,
                                source_now,
                                Some(ViewFetch {
                                    feed: &feed,
                                    closing_gap,
                                    repair: if confirmation { None } else { repair },
                                }),
                            )
                            .await
                    };
                    let observed_at = feed.source_now();
                    let (deadline, retry, remaining_gap, warning, pause) = {
                        let Ok(mut views) = history.views.entries.lock() else {
                            return;
                        };
                        let Some(view) = views
                            .get_mut(&id)
                            .filter(|view| view.created_revision == created)
                        else {
                            return;
                        };
                        view.loading = false;
                        if feed.desired.borrow().network != network {
                            view.refresh_at = Instant::now();
                            return;
                        }
                        let merged_at = observed_at
                            .or(source_now)
                            .unwrap_or_else(crate::store::now_ms);
                        let mut retry = None;
                        let pause = match result {
                            Ok(response) => {
                                if let Some(rows) = response["rows"].as_array() {
                                    view.merge(rows.iter().cloned(), &history.views.next_revision);
                                }
                                view.warning = response["warning"].as_str().map(str::to_owned);
                                if let Some(warning) = &view.warning {
                                    retry_failed_request(
                                        warning,
                                        generation,
                                        view.generation,
                                        HISTORY_BACKOFF,
                                    )
                                } else if missing_closed(
                                    &view.rows,
                                    merged_at,
                                    step,
                                    view.requested_limit,
                                )
                                .is_some()
                                {
                                    retry = closing_gap.filter(|_| !confirmation).and_then(|gap| {
                                        retry_after_close(gap, &view.rows, source_now, observed_at)
                                            .map(|pause| (gap, pause))
                                    });
                                    retry.map_or(HISTORY_BACKOFF, |(_, pause)| pause)
                                } else {
                                    Duration::from_millis(step.clamp(5_000, 60_000))
                                }
                            }
                            Err(error) => {
                                let delay = retry_failed_request(
                                    &error,
                                    generation,
                                    view.generation,
                                    RETRY,
                                );
                                view.warning = Some(error);
                                delay
                            }
                        };
                        let deadline = Instant::now() + pause;
                        view.refresh_at = deadline;
                        let remaining_gap = history.recovery_trace.get().and_then(|_| {
                            missing_closed(&view.rows, merged_at, step, view.requested_limit)
                        });
                        (
                            deadline,
                            retry,
                            remaining_gap,
                            view.warning.is_some(),
                            pause,
                        )
                    };
                    history.trace(&store, || json!({"event":"view-result","series":id,"gap":remaining_gap,
                        "warning":warning,"retryMs":pause.as_millis(),"scheduledClose":retry.is_some()}));
                    feed.candles.updates.publish(&id, true);
                    let Some((closing, _)) = retry else { return };
                    tokio::time::sleep_until(deadline.into()).await;
                    source_now = feed.source_now();
                    if !source_now.is_some_and(|now| now >= closing.confirm_at)
                        || feed.desired.borrow().network != network
                    {
                        return;
                    }
                    let reserved = history.views.entries.lock().ok().is_some_and(|mut views| {
                        views.get_mut(&id).is_some_and(|view| {
                            view.reserve_close_retry(created, deadline, closing.open)
                        })
                    });
                    if !reserved {
                        return;
                    }
                    generation = feed.generation.load(Ordering::SeqCst);
                    // 复核最近收盘点和后继周期，早前已补齐的区间无需重下。
                    args.start_time = Some(closing.open);
                    args.end_time = Some(closing.open.saturating_add(step));
                    args.limit = 2;
                }
            });
        }
        Ok(if token.is_some() {
            view_snapshot(view, &request, connected, source_now, gap.is_some())
        } else {
            Value::Null
        })
    }
}

fn frame_price(row: &Value, field: &str) -> Option<f64> {
    let value = row[field].as_str()?.parse::<f64>().ok()?;
    value.is_finite().then_some(value)
}

fn view_snapshot(
    view: &View,
    request: &ViewRequest,
    connected: bool,
    source_now: Option<u64>,
    gap: bool,
) -> Value {
    let mut window_start = None;
    let rows = (request.known_revision != Some(view.revision)).then(|| {
        let skip = view.rows.len().saturating_sub(usize::from(request.limit));
        let mut rows = view.rows.iter().skip(skip).peekable();
        if let Some(revision) = request.known_revision.filter(|revision| {
            request.tail_updates && (view.created_revision..view.revision).contains(revision)
        }) {
            window_start = rows.peek().map(|(time, _)| **time);
            // 只发从第一根变化的 K 线开始的连续尾段。窗口头部可独立裁剪。
            return rows
                .skip_while(|(_, row)| row.revision <= revision)
                .map(|(_, row)| &row.data)
                .collect::<Vec<_>>();
        }
        rows.map(|(_, row)| &row.data).collect::<Vec<_>>()
    });
    json!({
        "key":request.key,"interval":request.interval,"revision":view.revision,"rows":rows,
        "windowStart":window_start,
        "backfilling":view.loading||gap,"connected":connected,
        "warning":view.warning,"sourceNow":source_now,
        "liveAt":view.last_event_time.filter(|_| connected),
    })
}
