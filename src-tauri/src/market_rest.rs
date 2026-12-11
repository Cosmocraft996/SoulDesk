//! 同一数据目录的展示进程与警报后台共享币安公开接口的退避。
use crate::{
    network::{self, NetworkConfig, ResponseError as RequestError},
    reminder_store,
    store::{err, now_ms, AppResult, Store},
};
use reqwest::{header::HeaderMap, Client, Response, StatusCode};
use rusqlite::{params, TransactionBehavior};
use serde::{Deserialize, Serialize};
use std::{
    io::Read,
    sync::Mutex,
    time::{Duration, Instant},
};
use tokio_util::sync::CancellationToken;

#[derive(Clone, Copy)]
pub(crate) enum Budget {
    Spot,
    Futures,
    OpenInterest,
}

impl Budget {
    pub(crate) fn for_market(market: &str) -> Self {
        if market == "spot" {
            Self::Spot
        } else {
            Self::Futures
        }
    }

    fn name(self) -> &'static str {
        match self {
            Self::Spot => "spot",
            Self::Futures => "usd_m",
            Self::OpenInterest => "openInterestHist",
        }
    }
}

#[derive(Deserialize, Serialize)]
struct Cooldown {
    until: u64,
    attempts: u8,
}

fn read(db: &rusqlite::Connection, key: &str) -> AppResult<Option<Cooldown>> {
    reminder_store::preference(db, key)?
        .map(|value| serde_json::from_str(&value).map_err(err))
        .transpose()
}

fn key(route: &str, scope: &str) -> String {
    format!("market.rest.v1/{scope}/{route}")
}

fn cooldown_until(db: &rusqlite::Connection, route: &str, budget: Budget) -> AppResult<u64> {
    Ok([
        read(db, &key(route, "ban"))?,
        read(db, &key(route, budget.name()))?,
    ]
    .into_iter()
    .flatten()
    .map(|state| state.until)
    .max()
    .unwrap_or(0))
}

fn limited(until: u64, now: u64) -> String {
    format!(
        "RATE_LIMITED: 币安行情限流，约 {} 秒后重试",
        until.saturating_sub(now).div_ceil(1000).max(1)
    )
}

fn check(store: &Store, route: &str, budget: Budget, now: u64) -> AppResult<()> {
    let db = store.db.lock().map_err(err)?;
    let until = cooldown_until(&db, route, budget)?;
    if until > now {
        return Err(limited(until, now));
    }
    Ok(())
}

pub(super) fn observe(
    store: &Store,
    route: &str,
    budget: Budget,
    url: &str,
    status: StatusCode,
    headers: &HeaderMap,
    now: u64,
) -> AppResult<Option<u64>> {
    let scope = match status.as_u16() {
        418 => "ban",
        429 => budget.name(),
        _ => return Ok(None),
    };
    let key = key(route, scope);
    let retry_after = headers
        .get("retry-after")
        .and_then(|value| value.to_str().ok())
        .and_then(|value| {
            value.parse::<u64>().ok().or_else(|| {
                chrono::DateTime::parse_from_rfc2822(value)
                    .ok()
                    .map(|at| (at.timestamp() - (now / 1000) as i64).max(0) as u64)
            })
        });
    let until = {
        let mut db = store.db.lock().map_err(err)?;
        let tx = db
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(err)?;
        let mut state = read(&tx, &key)?
            .filter(|state| now.saturating_sub(state.until) < 3_600_000)
            .unwrap_or(Cooldown {
                until: now,
                attempts: 0,
            });
        let cooling = state.until > now;
        if !cooling || retry_after.is_some() || status.as_u16() == 418 {
            let fallback = if status.as_u16() == 418 {
                120
            } else {
                15 << state.attempts.min(4)
            };
            let seconds = retry_after.unwrap_or(fallback).clamp(1, 3 * 24 * 3600);
            state.until = state.until.max(now.saturating_add(seconds * 1000));
            if !cooling {
                state.attempts = state.attempts.saturating_add(1);
            }
            tx.execute(
                "INSERT INTO app_settings(key,value) VALUES(?1,?2)
                 ON CONFLICT(key) DO UPDATE SET value=excluded.value",
                params![key, serde_json::to_string(&state).map_err(err)?],
            )
            .map_err(err)?;
        }
        let until = cooldown_until(&tx, route, budget)?;
        tx.commit().map_err(err)?;
        until
    };
    let wait = until.saturating_sub(now).div_ceil(1000);
    let parsed = url::Url::parse(url).ok();
    let path = parsed.as_ref().map_or(url, url::Url::path);
    let _ = store.log(
        "market",
        &format!("{path} HTTP {}, 冷却 {wait} 秒", status.as_u16()),
    );
    Ok(Some(until))
}

fn public_client(config: &NetworkConfig) -> AppResult<Client> {
    // 每个进程只保留当前代理配置的池，长时间空闲的套接字由客户端释放。
    static CURRENT: Mutex<Option<(NetworkConfig, Client)>> = Mutex::new(None);
    let mut current = CURRENT.lock().map_err(err)?;
    if let Some((_, client)) = current.as_ref().filter(|(route, _)| route == config) {
        return Ok(client.clone());
    }
    config.validate()?;
    let mut builder = Client::builder()
        .no_proxy()
        .redirect(reqwest::redirect::Policy::none())
        .pool_idle_timeout(Duration::from_secs(15))
        .pool_max_idle_per_host(2);
    if let Some(proxy) = config.proxy_url() {
        builder = builder.proxy(reqwest::Proxy::all(proxy).map_err(err)?);
    }
    let client = builder.build().map_err(err)?;
    *current = Some((config.clone(), client.clone()));
    Ok(client)
}

async fn fetch(
    store: Option<&Store>,
    config: &NetworkConfig,
    budget: Budget,
    url: &str,
    timeout: Duration,
    gzip: bool,
) -> Result<Response, RequestError> {
    let route = store
        .map(|_| serde_json::to_string(config).map_err(err))
        .transpose()?;
    let scope = store.zip(route.as_deref());
    if let Some((store, route)) = scope {
        check(store, route, budget, now_ms())?;
    }
    let mut request = public_client(config)?.get(url).timeout(timeout);
    if gzip {
        request = request.header(reqwest::header::ACCEPT_ENCODING, "gzip");
    }
    let response = request.send().await.map_err(RequestError::Transport)?;
    if let Some((store, route)) = scope {
        if let Some(until) = observe(
            store,
            route,
            budget,
            url,
            response.status(),
            response.headers(),
            now_ms(),
        )? {
            return Err(limited(until, now_ms()).into());
        }
    }
    Ok(response)
}

pub(crate) type ClockSample = (u64, Instant);

pub(crate) async fn exchange_clock(
    store: Option<&Store>,
    config: &NetworkConfig,
    budget: Budget,
    url: &str,
    timeout: Duration,
) -> Result<ClockSample, RequestError> {
    let started = Instant::now();
    let response = fetch(store, config, budget, url, timeout, false).await?;
    let data = network::read_bounded_response(response, 1024).await?;
    let server: serde_json::Value = serde_json::from_slice(&data).map_err(err)?;
    let anchor = Instant::now();
    let elapsed = anchor.duration_since(started);
    if elapsed > Duration::from_secs(5) {
        return Err("CLOCK_UNCERTAIN: 时间请求往返超过5秒".to_owned().into());
    }
    let source = server["serverTime"]
        .as_u64()
        .filter(|time| *time > 0)
        .and_then(|time| time.checked_add(elapsed.as_millis() as u64 / 2))
        .ok_or_else(|| "PROTOCOL_CHANGED: 无有效服务器时间".to_owned())?;
    Ok((source, anchor))
}

pub(crate) async fn get(
    store: Option<&Store>,
    config: &NetworkConfig,
    budget: Budget,
    url: &str,
    max_bytes: usize,
) -> Result<Vec<u8>, RequestError> {
    let response = fetch(store, config, budget, url, Duration::from_secs(8), false).await?;
    network::read_bounded_response(response, max_bytes).await
}

pub(crate) fn rate_limited(error: &RequestError) -> bool {
    matches!(error, RequestError::Rejected(detail) if detail.starts_with("RATE_LIMITED:"))
}

const MAX_CATALOG_BYTES: usize = 16 * 1024 * 1024;
const MAX_COMPRESSED_CATALOG_BYTES: usize = 4 * 1024 * 1024;

#[derive(Debug)]
pub(crate) struct CatalogPayload {
    pub(crate) wire: Vec<u8>,
    pub(crate) gzip: bool,
}

impl CatalogPayload {
    pub(crate) fn decode(self) -> AppResult<Vec<u8>> {
        if !self.gzip {
            return Ok(self.wire);
        }
        let mut decoded = Vec::new();
        flate2::read::MultiGzDecoder::new(self.wire.as_slice())
            .take((MAX_CATALOG_BYTES + 1) as u64)
            .read_to_end(&mut decoded)
            .map_err(err)?;
        if decoded.len() > MAX_CATALOG_BYTES {
            return Err("LIMIT: 解压后的交易目录过大".into());
        }
        Ok(decoded)
    }
}

pub(crate) async fn bootstrap(
    store: Option<&Store>,
    config: &NetworkConfig,
    budget: Budget,
    url: &str,
    cancel: &CancellationToken,
) -> AppResult<CatalogPayload> {
    let request = async {
        let response = fetch(store, config, budget, url, Duration::from_secs(15), true).await?;
        let gzip = match response.headers().get(reqwest::header::CONTENT_ENCODING) {
            None => false,
            Some(encoding) if encoding.as_bytes().eq_ignore_ascii_case(b"identity") => false,
            Some(encoding) if encoding.as_bytes().eq_ignore_ascii_case(b"gzip") => true,
            Some(_) => return Err("PROTOCOL_CHANGED: 交易目录压缩格式无效".into()),
        };
        let max_bytes = if gzip {
            MAX_COMPRESSED_CATALOG_BYTES
        } else {
            MAX_CATALOG_BYTES
        };
        let wire = network::read_bounded_response(response, max_bytes).await?;
        Ok(CatalogPayload { wire, gzip })
    };
    tokio::select! {
        biased;
        _ = cancel.cancelled() => Err("CANCELLED".into()),
        result = request => result,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    #[test]
    fn catalog_decodes_compressed_or_plain_data_and_caps_gzip_expansion() {
        let text = br#"{"symbols":[]}"#;
        let decode = |wire, gzip| CatalogPayload { wire, gzip }.decode();
        let compress = |text: &[u8]| {
            let mut gzip = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::fast());
            gzip.write_all(text).unwrap();
            gzip.finish().unwrap()
        };
        assert_eq!(decode(text.to_vec(), false).unwrap(), text);
        assert_eq!(decode(compress(text), true).unwrap(), text);
        assert!(decode(b"broken gzip".to_vec(), true).is_err());
        let oversized = compress(&vec![0; MAX_CATALOG_BYTES + 1]);
        assert!(decode(oversized, true).unwrap_err().starts_with("LIMIT:"));
    }

    #[tokio::test]
    async fn rate_limit_seen_by_history_also_blocks_worker_requests() {
        let root =
            std::env::temp_dir().join(format!("souldesk-market-limit-{}", uuid::Uuid::new_v4()));
        let history = Store::open(root.clone()).unwrap();
        let worker = Store::open_market_worker(root, "rate-limit-test").unwrap();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}/fapi/v1/klines", listener.local_addr().unwrap());
        let server = tokio::spawn(async move {
            let (mut socket, _) = listener.accept().await.unwrap();
            let mut bytes = Vec::new();
            while !bytes.ends_with(b"\r\n\r\n") {
                bytes.push(socket.read_u8().await.unwrap());
            }
            socket.write_all(b"HTTP/1.1 429 Too Many Requests\r\nRetry-After: 37\r\nContent-Length: 0\r\nConnection: close\r\n\r\n").await.unwrap();
        });
        let direct = NetworkConfig::Direct;
        let route = serde_json::to_string(&direct).unwrap();
        let first = get(Some(&history), &direct, Budget::Futures, &url, 1024)
            .await
            .unwrap_err();
        assert!(rate_limited(&first));
        let first = String::from(first);
        let seconds = first
            .strip_prefix("RATE_LIMITED: 币安行情限流，约 ")
            .and_then(|text| text.strip_suffix(" 秒后重试"))
            .and_then(|text| text.parse::<u64>().ok())
            .unwrap();
        assert!((1..=37).contains(&seconds));
        server.await.unwrap();
        let error = bootstrap(
            Some(&worker),
            &direct,
            Budget::Futures,
            &url.replace("klines", "time"),
            &CancellationToken::new(),
        )
        .await
        .unwrap_err();
        assert!(error.starts_with("RATE_LIMITED"));
        let probe = exchange_clock(
            Some(&worker),
            &direct,
            Budget::Futures,
            &url.replace("klines", "time"),
            Duration::from_secs(2),
        )
        .await
        .unwrap_err();
        assert!(!probe.transport_failed());
        assert!(String::from(probe).starts_with("RATE_LIMITED:"));
        let now = now_ms();
        assert!(check(&worker, &route, Budget::OpenInterest, now).is_ok());
        assert!(check(&worker, "other-route", Budget::Futures, now).is_ok());
        assert!(check(&worker, &route, Budget::Futures, now + 37_000).is_ok());
        assert_eq!(
            observe(
                &worker,
                &route,
                Budget::OpenInterest,
                "/futures/data/openInterestHist",
                StatusCode::IM_A_TEAPOT,
                &HeaderMap::new(),
                now,
            )
            .unwrap(),
            Some(now + 120_000)
        );
        assert!(check(&history, &route, Budget::Spot, now).is_err());
        assert!(check(&history, &route, Budget::Futures, now + 120_000).is_ok());
    }

    #[test]
    fn observed_rate_limit_reports_the_later_route_cooldown() {
        let root =
            std::env::temp_dir().join(format!("souldesk-market-limit-{}", uuid::Uuid::new_v4()));
        let store = Store::open(root).unwrap();
        let route = "test-route";
        let now = 1_000_000;
        let mut headers = HeaderMap::new();
        headers.insert("retry-after", "120".parse().unwrap());
        assert_eq!(
            observe(
                &store,
                route,
                Budget::Spot,
                "/spot",
                StatusCode::IM_A_TEAPOT,
                &headers,
                now
            )
            .unwrap(),
            Some(now + 120_000)
        );
        headers.insert("retry-after", "37".parse().unwrap());
        assert_eq!(
            observe(
                &store,
                route,
                Budget::Futures,
                "/futures",
                StatusCode::TOO_MANY_REQUESTS,
                &headers,
                now + 500
            )
            .unwrap(),
            Some(now + 120_000)
        );
        assert_eq!(
            observe(
                &store,
                route,
                Budget::Futures,
                "/futures",
                StatusCode::BAD_GATEWAY,
                &headers,
                now + 500
            )
            .unwrap(),
            None
        );
    }
}
