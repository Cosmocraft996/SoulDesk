//! 同一数据目录的展示进程与警报后台共享币安公开接口的退避。
use crate::{
    network::{self, NetworkConfig},
    reminder_store,
    store::{err, now_ms, AppResult, Store},
};
use reqwest::{header::HeaderMap, StatusCode};
use rusqlite::{params, TransactionBehavior};
use serde::{Deserialize, Serialize};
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

fn check(store: &Store, route: &str, budget: Budget, now: u64) -> AppResult<()> {
    let db = store.db.lock().map_err(err)?;
    let until = [
        read(&db, &key(route, "ban"))?,
        read(&db, &key(route, budget.name()))?,
    ]
    .into_iter()
    .flatten()
    .map(|state| state.until)
    .max()
    .unwrap_or(0);
    if until > now {
        return Err(format!(
            "RATE_LIMITED: 币安行情限流，约 {} 秒后重试",
            (until - now).div_ceil(1000)
        ));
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
) -> AppResult<()> {
    let scope = match status.as_u16() {
        418 => "ban",
        429 => budget.name(),
        _ => return Ok(()),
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
    let wait = {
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
        tx.commit().map_err(err)?;
        (state.until - now).div_ceil(1000)
    };
    let parsed = url::Url::parse(url).ok();
    let path = parsed.as_ref().map_or(url, url::Url::path);
    let _ = store.log(
        "market",
        &format!("{path} HTTP {}, 冷却 {wait} 秒", status.as_u16()),
    );
    Ok(())
}

pub(crate) async fn get(
    store: Option<&Store>,
    config: &NetworkConfig,
    budget: Budget,
    url: &str,
    max_bytes: usize,
) -> AppResult<Vec<u8>> {
    let Some(store) = store else {
        return network::http_get_bounded(config, url, max_bytes).await;
    };
    let route = serde_json::to_string(config).map_err(err)?;
    check(store, &route, budget, now_ms())?;
    let mut observed = Ok(());
    let result =
        network::http_get_bounded_observed(config, url, max_bytes, &[], |status, headers| {
            observed = observe(store, &route, budget, url, status, headers, now_ms());
        })
        .await;
    observed?;
    result
}

pub(crate) async fn bootstrap(
    store: Option<&Store>,
    config: &NetworkConfig,
    budget: Budget,
    url: &str,
    cancel: &CancellationToken,
) -> AppResult<String> {
    let Some(store) = store else {
        return network::http_get(config, url, cancel).await;
    };
    let route = serde_json::to_string(config).map_err(err)?;
    check(store, &route, budget, now_ms())?;
    let mut observed = Ok(());
    let result = network::http_get_observed(config, url, cancel, |status, headers| {
        observed = observe(store, &route, budget, url, status, headers, now_ms());
    })
    .await;
    observed?;
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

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
        assert!(get(Some(&history), &direct, Budget::Futures, &url, 1024)
            .await
            .unwrap_err()
            .contains("429"));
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
        let now = now_ms();
        assert!(check(&worker, &route, Budget::OpenInterest, now).is_ok());
        assert!(check(&worker, "other-route", Budget::Futures, now).is_ok());
        assert!(check(&worker, &route, Budget::Futures, now + 37_000).is_ok());
        observe(
            &worker,
            &route,
            Budget::OpenInterest,
            "/futures/data/openInterestHist",
            StatusCode::IM_A_TEAPOT,
            &HeaderMap::new(),
            now,
        )
        .unwrap();
        assert!(check(&history, &route, Budget::Spot, now).is_err());
        assert!(check(&history, &route, Budget::Futures, now + 120_000).is_ok());
    }
}
