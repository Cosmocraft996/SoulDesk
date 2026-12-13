//! 规则状态与逻辑事件原子保存；系统递送只能在提交之后开始。
use crate::{
    alerts::{self, AlertEvent, Context, Observation, Rule, RuleState},
    market_replay::{self, Coverage, Progress},
    store::{err, AppResult, Store},
};
use rusqlite::{params, Connection, OptionalExtension};
use serde_json::{json, Value};
use std::collections::HashMap;

const HISTORY_DAYS_KEY: &str = "alerts.history.retention_days";
const DEFAULT_HISTORY_DAYS: u32 = 3;
const DAY_MS: u64 = 24 * 60 * 60 * 1_000;
const HISTORY_LIMIT: u64 = 1_000;
const HISTORY_PRUNE_BATCH: usize = 1_000;

// 桌面和独立警报核心使用不同连接。订阅集合的版本与规则修改一起提交和回滚。
pub(crate) fn install(db: &Connection) -> AppResult<()> {
    let tx = db.unchecked_transaction().map_err(err)?;
    tx.execute_batch(
        "CREATE INDEX IF NOT EXISTS alert_events_pending ON alert_events(created)
            WHERE notification='pending';
         CREATE TABLE IF NOT EXISTS market_rule_revision(
            id INTEGER PRIMARY KEY CHECK(id=1), revision INTEGER NOT NULL);
         INSERT INTO market_rule_revision VALUES(1,0) ON CONFLICT DO NOTHING;
         CREATE TRIGGER IF NOT EXISTS market_rule_added AFTER INSERT ON alert_rules
           BEGIN UPDATE market_rule_revision SET revision=revision+1 WHERE id=1; END;
         CREATE TRIGGER IF NOT EXISTS market_rule_removed AFTER DELETE ON alert_rules
           BEGIN UPDATE market_rule_revision SET revision=revision+1 WHERE id=1; END;
         CREATE TRIGGER IF NOT EXISTS market_rule_changed AFTER UPDATE ON alert_rules
           WHEN old.enabled IS NOT new.enabled OR old.market_key IS NOT new.market_key
             OR json_extract(old.state,'$.completed') IS NOT json_extract(new.state,'$.completed')
           BEGIN UPDATE market_rule_revision SET revision=revision+1 WHERE id=1; END;",
    )
    .map_err(err)?;
    tx.commit().map_err(err)
}

pub fn save_rule(store: &Store, rule: &Rule, expected_revision: Option<u64>) -> AppResult<()> {
    rule.validate()?;
    let mut db = store.db.lock().map_err(err)?;
    let tx = db
        .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)
        .map_err(err)?;
    let previous: Option<(u64, String, String)> = tx
        .query_row(
            "SELECT revision,definition,state FROM alert_rules WHERE id=?1",
            [&rule.id],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )
        .optional()
        .map_err(err)?;
    let state = match (expected_revision, previous) {
        (None, None) if rule.revision == 1 => RuleState::default(),
        (Some(expected), Some((revision, definition, state))) if expected == revision => {
            alerts::revise(
                &serde_json::from_str(&definition).map_err(err)?,
                rule,
                &serde_json::from_str(&state).map_err(err)?,
            )?
        }
        _ => return Err("CONFLICT: 规则不存在、已存在或版本已变化，请刷新".into()),
    };
    tx.execute("INSERT INTO alert_rules(id,revision,definition,state,enabled,market_key) VALUES(?1,?2,?3,?4,?5,?6) ON CONFLICT(id) DO UPDATE SET revision=excluded.revision,definition=excluded.definition,state=excluded.state,enabled=excluded.enabled,market_key=excluded.market_key",params![rule.id,rule.revision,serde_json::to_string(rule).map_err(err)?,serde_json::to_string(&state).map_err(err)?,rule.enabled,serde_json::to_string(&rule.key).map_err(err)?]).map_err(err)?;
    tx.commit().map_err(err)
}

pub fn list_rules(store: &Store) -> AppResult<Vec<(Rule, RuleState)>> {
    let db = store.db.lock().map_err(err)?;
    rules_in(&db)
}

pub(crate) fn active_rule_keys(
    db: &Connection,
) -> AppResult<impl Iterator<Item = alerts::MarketKey>> {
    Ok(rules_in(db)?
        .into_iter()
        .filter(|(rule, state)| rule.enabled && !state.completed)
        .map(|(rule, _)| rule.key))
}

fn rules_in(db: &Connection) -> AppResult<Vec<(Rule, RuleState)>> {
    let mut query = db
        .prepare_cached("SELECT definition,state FROM alert_rules ORDER BY rowid")
        .map_err(err)?;
    let values = query
        .query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))
        .map_err(err)?
        .map(|row| {
            let (rule, state) = row.map_err(err)?;
            Ok((
                serde_json::from_str(&rule).map_err(err)?,
                serde_json::from_str(&state).map_err(err)?,
            ))
        })
        .collect();
    values
}

#[derive(Default)]
pub struct Engine {
    states: HashMap<String, (u64, RuleState)>,
}
impl Engine {
    pub fn process(
        &mut self,
        store: &Store,
        quote: &Observation,
        context: Context,
    ) -> AppResult<Vec<AlertEvent>> {
        self.process_live(store, quote, context, None)
    }

    pub(crate) fn process_live(
        &mut self,
        store: &Store,
        quote: &Observation,
        context: Context,
        progress: Option<&mut Progress>,
    ) -> AppResult<Vec<AlertEvent>> {
        let mut db = store.db.lock().map_err(err)?;
        let tx = db
            .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)
            .map_err(err)?;
        let key = serde_json::to_string(&quote.key).map_err(err)?;
        let rows = {
            let mut query = tx
                .prepare(
                    "SELECT definition,state FROM alert_rules WHERE market_key=?1 AND enabled=1",
                )
                .map_err(err)?;
            let rows = query
                .query_map([&key], |r| {
                    Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))
                })
                .map_err(err)?;
            rows.collect::<Result<Vec<_>, _>>().map_err(err)?
        };
        let mut updates = Vec::new();
        let mut events = Vec::new();
        let rows = rows
            .into_iter()
            .map(|(definition, persisted)| {
                let rule: Rule = serde_json::from_str(&definition).map_err(err)?;
                let state: RuleState = serde_json::from_str(&persisted).map_err(err)?;
                Ok((rule, persisted, state))
            })
            .collect::<AppResult<Vec<_>>>()?;
        let mut changed = false;
        let mut tracked = false;
        let mut versions = market_replay::RuleVersions::new();
        let progress = progress.filter(|_| alerts::quote_fresh(quote, context));
        let coverage = progress
            .as_ref()
            .and_then(|progress| progress.coverage.as_ref());
        let live_versions = || {
            let mut versions = rows
                .iter()
                .filter(|(_, _, state)| !state.completed)
                .map(|(rule, _, _)| (rule.id.clone(), rule.revision))
                .collect::<Vec<_>>();
            versions.sort_unstable();
            versions
        };
        let replay = match coverage {
            Some(Coverage::Verified { baseline, trades }) if baseline.rules == live_versions() => {
                Some((baseline, trades))
            }
            _ => None,
        };
        if let Some(progress) = &progress {
            if rows.iter().any(|(_, _, state)| !state.completed) {
                let gap = match coverage {
                    Some(Coverage::Gap { from, reason }) => Some((*from, *reason)),
                    Some(Coverage::Verified { baseline, .. }) if replay.is_none() => {
                        Some((Some(baseline.time), "停机前后的生效规则版本不一致"))
                    }
                    _ => None,
                };
                if let Some((from, reason)) = gap {
                    market_replay::save_gap(&tx, &key, &progress.checkpoint, from, reason)?;
                }
            }
        }
        for (rule, persisted, loaded) in rows {
            tracked |= !loaded.completed;
            let state = self
                .states
                .get(&rule.id)
                // 保存时只有触发参数变更会把持久化状态重置为未初始化。
                // 渠道和名称变更可保留同一进程内的上一笔基准。
                .filter(|(revision, state)| {
                    loaded.initialized
                        && loaded.sequence == state.sequence
                        && (*revision == rule.revision
                            || rule.condition == alerts::Condition::Cross)
                })
                .map(|(_, state)| state)
                .unwrap_or(&loaded);
            let result = if let Some((baseline, trades)) = replay.filter(|_| !loaded.completed) {
                let mut previous = loaded.clone();
                previous.resume_from(baseline.time, &baseline.price, quote.generation)?;
                let mut last_time = baseline.time;
                let mut last_price = baseline.price.as_str();
                for (index, trade) in trades.iter().enumerate() {
                    let historical = Observation {
                        key: quote.key.clone(),
                        price: trade.price.clone(),
                        source_utc_ms: trade.time,
                        received_mono_ms: trade.time,
                        generation: quote.generation,
                        ordinal: index as u64 + 1,
                        recovered: false,
                        valid: true,
                    };
                    let recovered = alerts::evaluate(
                        &rule,
                        &previous,
                        &historical,
                        Context {
                            clock: alerts::Clock {
                                utc_ms: trade.time,
                                mono_ms: trade.time,
                            },
                            generation: quote.generation,
                            source_now_utc_ms: trade.time,
                        },
                    )?;
                    if let Some(mut event) = recovered.event {
                        event.replayed = true;
                        insert_event(&tx, &event)?;
                        events.push(event);
                    }
                    previous = recovered.state;
                    last_time = trade.time;
                    last_price = &trade.price;
                }
                previous.resume_from(last_time, last_price, quote.generation)?;
                let continued = Observation {
                    recovered: false,
                    ..quote.clone()
                };
                alerts::evaluate(&rule, &previous, &continued, context)?
            } else {
                alerts::evaluate(&rule, state, quote, context)?
            };
            if result.clock_shift {
                // 诊断文件故障不能中断规则状态和事件的原子提交。
                let _ = store.log(
                    "clock_shift",
                    &format!(
                        "规则 {} 本地UTC={} 源校时UTC={} 单调时间={}",
                        rule.id,
                        context.clock.utc_ms,
                        context.source_now_utc_ms,
                        context.clock.mono_ms
                    ),
                );
            }
            let encoded = serde_json::to_string(&result.state).map_err(err)?;
            if encoded != persisted {
                changed = true;
                tx.execute(
                    "UPDATE alert_rules SET state=?1 WHERE id=?2 AND revision=?3",
                    params![encoded, rule.id, rule.revision],
                )
                .map_err(err)?;
            }
            if let Some(event) = result.event {
                insert_event(&tx, &event)?;
                events.push(event);
            }
            if progress.is_some() && !result.state.completed {
                versions.push((rule.id.clone(), rule.revision));
            }
            updates.push((rule.id, (rule.revision, result.state)));
        }
        if let Some(progress) = progress {
            versions.sort_unstable();
            progress.checkpoint.rules = versions;
            if tracked && (progress.save_checkpoint || changed) {
                market_replay::save_checkpoint(&tx, &key, &progress.checkpoint)?;
            }
        }
        tx.commit().map_err(err)?;
        // 只有事务提交成功才推进内存去重、单调时钟和运行状态。
        self.states.extend(updates);
        Ok(events)
    }
    pub fn retain_rules(&mut self, store: &Store) -> AppResult<()> {
        let ids = list_rules(store)?
            .into_iter()
            .map(|(r, _)| r.id)
            .collect::<std::collections::HashSet<_>>();
        self.states.retain(|id, _| ids.contains(id));
        Ok(())
    }
}

fn insert_event(db: &Connection, event: &AlertEvent) -> AppResult<()> {
    let sound = if event.notification
        && event.notification_channel == alerts::NotificationChannel::Island
    {
        "island"
    } else {
        "suppressed"
    };
    db.execute("INSERT INTO alert_events(id,rule_id,revision,sequence,event,created,notification,sound) VALUES(?1,?2,?3,?4,?5,?6,?7,?8)",params![event.id,event.rule_id,event.revision,event.sequence,serde_json::to_string(event).map_err(err)?,event.created_utc_ms,if event.notification {"pending"}else{"suppressed"},sound]).map_err(err)?;
    Ok(())
}

pub fn list_events(store: &Store, offset: u64, limit: u32) -> AppResult<Vec<Value>> {
    let remaining = HISTORY_LIMIT.saturating_sub(offset);
    if remaining == 0 {
        return Ok(Vec::new());
    }
    let db = store.db.lock().map_err(err)?;
    let mut query=db.prepare("SELECT event,notification,sound,notification_attempts,sound_attempts,notification_error,sound_error FROM alert_events WHERE coalesce(json_extract(event,'$.historyCleared'),0)=0 ORDER BY created DESC,rowid DESC LIMIT ?1 OFFSET ?2").map_err(err)?;
    let rows = query
        .query_map(
            params![u64::from(limit.clamp(1, 100)).min(remaining), offset],
            |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, String>(2)?,
                    r.get::<_, u32>(3)?,
                    r.get::<_, u32>(4)?,
                    r.get::<_, Option<String>>(5)?,
                    r.get::<_, Option<String>>(6)?,
                ))
            },
        )
        .map_err(err)?;
    rows.map(|row| {
        let (event, n, s, na, sa, ne, se) = row.map_err(err)?;
        let mut value: Value = serde_json::from_str(&event).map_err(err)?;
        value["notification"] = json!(n);
        value["sound"] = json!(s);
        value["notificationAttempts"] = json!(na);
        value["soundAttempts"] = json!(sa);
        value["notificationError"] = json!(ne);
        value["soundError"] = json!(se);
        Ok(value)
    })
    .collect()
}

fn history_days(db: &Connection) -> AppResult<Option<u32>> {
    let value = crate::reminder_store::preference(db, HISTORY_DAYS_KEY)?;
    let days = value
        .and_then(|value| value.parse().ok())
        .unwrap_or(DEFAULT_HISTORY_DAYS);
    Ok((days > 0).then_some(days))
}

pub(crate) fn history_settings(store: &Store, days: Option<&Value>) -> AppResult<Value> {
    let db = store.db.lock().map_err(err)?;
    if let Some(value) = days {
        let days = if value.is_null() {
            0
        } else {
            value
                .as_u64()
                .and_then(|value| u32::try_from(value).ok())
                .filter(|&value| value > 0)
                .ok_or("INVALID_ARGUMENT: 保留天数必须为正整数")?
        };
        db.execute(
            "INSERT INTO app_settings(key,value) VALUES(?1,?2) ON CONFLICT(key) DO UPDATE SET value=excluded.value",
            params![HISTORY_DAYS_KEY, days.to_string()],
        ).map_err(err)?;
    }
    Ok(json!({"days":history_days(&db)?}))
}

pub(crate) fn clear_history(store: &Store) -> AppResult<usize> {
    // 报警事件也是通知动作的依据。先从日志清除，后台再按保留期限删除数据。
    store.db.lock().map_err(err)?.execute(
        "UPDATE alert_events SET event=json_set(event,'$.historyCleared',1) WHERE coalesce(json_extract(event,'$.historyCleared'),0)=0",
        [],
    ).map_err(err)
}

pub(crate) fn prune_history(
    store: &Store,
    now: u64,
    active: &[&str],
    source_now: Option<u64>,
) -> AppResult<bool> {
    let mut db = store.db.lock().map_err(err)?;
    let tx = db
        .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)
        .map_err(err)?;
    let cutoff = |days: u32| now.saturating_sub(u64::from(days) * DAY_MS);
    let visible_cutoff = history_days(&tx)?.map(cutoff).unwrap_or(0);
    let cleared_cutoff = cutoff(DEFAULT_HISTORY_DAYS).max(visible_cutoff);
    if let Some(source_now) = source_now {
        expire_pending_notifications(&tx, source_now)?;
    }
    let (oldest_kept, oldest_rowid) = tx.query_row(
        "SELECT created,rowid FROM alert_events ORDER BY created DESC,rowid DESC LIMIT 1 OFFSET ?1",
        [HISTORY_LIMIT - 1],
        |row| Ok((Some(row.get::<_, u64>(0)?), Some(row.get::<_, i64>(1)?))),
    ).optional().map_err(err)?.unwrap_or_default();
    let removed = tx
        .execute(
            "DELETE FROM alert_events WHERE rowid IN (
           SELECT rowid FROM alert_events
           WHERE (created < ?1 OR (created < ?2 AND json_extract(event,'$.historyCleared')=1)
                    OR (created,rowid) < (?3,?4))
             AND notification NOT IN ('pending','sending')
             AND id NOT IN (SELECT value FROM json_each(?5))
           ORDER BY created,rowid LIMIT ?6
         )",
            params![
                visible_cutoff,
                cleared_cutoff,
                oldest_kept,
                oldest_rowid,
                serde_json::to_string(active).map_err(err)?,
                HISTORY_PRUNE_BATCH,
            ],
        )
        .map_err(err)?;
    let more = removed == HISTORY_PRUNE_BATCH;
    if !more {
        tx.execute(
            "UPDATE alert_events SET event=json_set(event,'$.historyCleared',1)
             WHERE created < ?1 AND coalesce(json_extract(event,'$.historyCleared'),0)=0",
            [visible_cutoff],
        )
        .map_err(err)?;
    }
    tx.commit().map_err(err)?;
    Ok(more)
}

pub(crate) fn notification_event(store: &Store, id: &str) -> AppResult<AlertEvent> {
    let db = store.db.lock().map_err(err)?;
    let raw: String = db
        .query_row("SELECT event FROM alert_events WHERE id=?1", [id], |row| {
            row.get(0)
        })
        .optional()
        .map_err(err)?
        .ok_or("该警报已经找不到")?;
    let event: AlertEvent = serde_json::from_str(&raw).map_err(err)?;
    if event.id != id || !event.notification {
        return Err("该警报没有通知入口".into());
    }
    event.key.validate()?;
    Ok(event)
}

#[derive(Clone, Copy, Debug)]
pub enum Channel {
    Notification,
    #[cfg(test)]
    Sound,
}
impl Channel {
    fn column(self) -> &'static str {
        match self {
            Self::Notification => "notification",
            #[cfg(test)]
            Self::Sound => "sound",
        }
    }
}
pub fn claim_delivery(store: &Store, id: &str, channel: Channel) -> AppResult<bool> {
    let column = channel.column();
    let sql=format!("UPDATE alert_events SET {column}='sending',{column}_attempts={column}_attempts+1 WHERE id=?1 AND {column}='pending' AND {column}_attempts<3");
    Ok(store
        .db
        .lock()
        .map_err(err)?
        .execute(&sql, [id])
        .map_err(err)?
        == 1)
}

pub fn finish_delivery(
    store: &Store,
    id: &str,
    channel: Channel,
    outcome: AppResult<()>,
) -> AppResult<()> {
    let column = channel.column();
    let (status, error) = match outcome {
        Ok(()) => ("sent", None),
        Err(message)
            if matches!(
                message.as_str(),
                crate::reminder_store::WINDOWS_DISABLED | crate::alert_notice::ISLAND_SUPPRESSED
            ) =>
        {
            ("suppressed", None)
        }
        Err(message) => (
            "failed",
            Some(message.chars().take(500).collect::<String>()),
        ),
    };
    let sql = format!(
        "UPDATE alert_events SET {column}=?1,{column}_error=?2 WHERE id=?3 AND {column}='sending'"
    );
    if store
        .db
        .lock()
        .map_err(err)?
        .execute(&sql, params![status, error, id])
        .map_err(err)?
        != 1
    {
        return Err("CONFLICT: 递送状态已变化".into());
    }
    Ok(())
}
pub fn finish_uncertain(store: &Store, id: &str, channel: Channel, message: &str) -> AppResult<()> {
    let column = channel.column();
    let sql=format!("UPDATE alert_events SET {column}='unknown',{column}_error=?1 WHERE id=?2 AND {column}='sending'");
    if store
        .db
        .lock()
        .map_err(err)?
        .execute(
            &sql,
            params![message.chars().take(500).collect::<String>(), id],
        )
        .map_err(err)?
        != 1
    {
        return Err("CONFLICT: 递送状态已变化".into());
    }
    Ok(())
}
pub fn retry_delivery(store: &Store, id: &str, channel: Channel) -> AppResult<()> {
    // 用户主动重试失败、不确定或过期的同一事件；发送中、已发送及关闭的渠道不重播。
    let column = channel.column();
    let sql=format!("UPDATE alert_events SET {column}='pending',{column}_error='用户主动重试' WHERE id=?1 AND {column} IN ('failed','unknown','expired') AND {column}_attempts<3 AND coalesce(json_extract(event,'$.historyCleared'),0)=0");
    if store
        .db
        .lock()
        .map_err(err)?
        .execute(&sql, [id])
        .map_err(err)?
        != 1
    {
        return Err("CONFLICT: 当前递送状态不能重试".into());
    }
    Ok(())
}
fn expire_pending_notifications(db: &Connection, now: u64) -> AppResult<()> {
    db.execute("UPDATE alert_events SET notification='expired' WHERE notification='pending' AND created<?1 AND coalesce(notification_error,'')!='用户主动重试'",[now.saturating_sub(120_000)]).map_err(err)?;
    Ok(())
}

pub fn pending_deliveries(
    store: &Store,
    read_clock: impl FnOnce() -> Option<u64>,
) -> AppResult<Vec<AlertEvent>> {
    let db = store.db.lock().map_err(err)?;
    // 空队列只读部分索引，不为没有待发送事件的轮询争抢写锁。
    let pending: bool = db
        .prepare_cached("SELECT EXISTS(SELECT 1 FROM alert_events WHERE notification='pending')")
        .and_then(|mut query| query.query_row([], |row| row.get(0)))
        .map_err(err)?;
    if !pending {
        return Ok(Vec::new());
    }
    // 空队列不读取进程间的校时文件。主动重试只发送用户选中的历史事件。
    let source_now = read_clock();
    if let Some(now) = source_now {
        expire_pending_notifications(&db, now)?;
    }
    let mut query = db.prepare_cached(
        "SELECT event FROM alert_events WHERE notification='pending' AND notification_attempts<3
         AND (?1 OR notification_error='用户主动重试') ORDER BY created,rowid LIMIT 50"
    ).map_err(err)?;
    let rows = query
        .query_map([source_now.is_some()], |r| r.get::<_, String>(0))
        .map_err(err)?;
    rows.map(|s| serde_json::from_str(&s.map_err(err)?).map_err(err))
        .collect()
}
pub fn remove_rule(store: &Store, id: &str, revision: u64) -> AppResult<()> {
    if store
        .db
        .lock()
        .map_err(err)?
        .execute(
            "DELETE FROM alert_rules WHERE id=?1 AND revision=?2",
            params![id, revision],
        )
        .map_err(err)?
        != 1
    {
        return Err("CONFLICT: 规则已变化，请刷新".into());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn local_clock_jump_is_logged_without_creating_a_price_event() {
        let root =
            std::env::temp_dir().join(format!("souldesk-clock-log-{}", uuid::Uuid::new_v4()));
        let store = Store::open(root.clone()).unwrap();
        let r = rule();
        save_rule(&store, &r, None).unwrap();
        let mut engine = Engine::default();
        let (q, c) = quote(&r, "99", 0);
        engine.process(&store, &q, c).unwrap();
        let (q, mut c) = quote(&r, "99", 1000);
        c.clock.utc_ms += 300_000;
        assert!(engine.process(&store, &q, c).unwrap().is_empty());
        assert!(std::fs::read_to_string(root.join("logs/current.jsonl"))
            .unwrap()
            .contains("clock_shift"));
        assert!(list_events(&store, 0, 20).unwrap().is_empty());
    }
    #[test]
    fn an_interrupted_sender_is_unknown_without_a_replayable_failure() {
        let store = Store::open(
            std::env::temp_dir().join(format!("souldesk-uncertain-{}", uuid::Uuid::new_v4())),
        )
        .unwrap();
        let r = rule();
        save_rule(&store, &r, None).unwrap();
        let (q, c) = quote(&r, "100", 0);
        let event = Engine::default().process(&store, &q, c).unwrap().remove(0);
        assert!(claim_delivery(&store, &event.id, Channel::Notification).unwrap());
        finish_uncertain(&store, &event.id, Channel::Notification, "发送任务中断").unwrap();
        assert_eq!(
            list_events(&store, 0, 20).unwrap()[0]["notification"],
            "unknown"
        );
        assert!(!claim_delivery(&store, &event.id, Channel::Notification).unwrap());
    }
    use crate::alerts::{Clock, Context, Direction, MarketKey, Mode, Observation, PriceKind};
    #[test]
    fn clock_log_failure_does_not_rollback_a_real_event() {
        let root =
            std::env::temp_dir().join(format!("souldesk-log-failure-{}", uuid::Uuid::new_v4()));
        let store = Store::open(root.clone()).unwrap();
        std::fs::create_dir_all(root.join("logs/current.jsonl")).unwrap();
        assert!(store.log("test", "受控日志故障").is_err());
        let r = rule();
        save_rule(&store, &r, None).unwrap();
        let mut engine = Engine::default();
        let (q, c) = quote(&r, "99", 0);
        engine.process(&store, &q, c).unwrap();
        let (q, mut c) = quote(&r, "100", 1000);
        c.clock.utc_ms += 300_000;
        assert_eq!(engine.process(&store, &q, c).unwrap().len(), 1);
        assert!(list_rules(&store).unwrap()[0].1.completed);
        assert_eq!(list_events(&store, 0, 20).unwrap().len(), 1);
    }

    #[test]
    fn subscriptions_follow_committed_changes_across_connections() {
        let root =
            std::env::temp_dir().join(format!("souldesk-rule-version-{}", uuid::Uuid::new_v4()));
        let desktop = Store::open(root.clone()).unwrap();
        let worker = Store::open_market_worker(root, "market-core").unwrap();
        let revision = || {
            worker
                .db
                .lock()
                .unwrap()
                .query_row(
                    "SELECT revision FROM market_rule_revision WHERE id=1",
                    [],
                    |row| row.get::<_, u64>(0),
                )
                .unwrap()
        };
        let mut r = rule();
        let initial = revision();
        save_rule(&desktop, &r, None).unwrap();
        assert!(revision() > initial);
        let added = revision();
        {
            let mut db = desktop.db.lock().unwrap();
            let tx = db.transaction().unwrap();
            tx.execute("DELETE FROM alert_rules", []).unwrap();
            assert_eq!(revision(), added);
            tx.rollback().unwrap();
        }
        let mut engine = Engine::default();
        let (q, c) = quote(&r, "99", 0);
        engine.process(&worker, &q, c).unwrap();
        assert_eq!(revision(), added);
        let (q, c) = quote(&r, "100", 1000);
        engine.process(&worker, &q, c).unwrap();
        let completed = revision();
        assert!(completed > added && crate::business::rule_keys(&worker).unwrap().is_empty());
        r.revision = 2;
        r.key = MarketKey::spot("ETHUSDT");
        save_rule(&desktop, &r, Some(1)).unwrap();
        let moved = revision();
        assert!(
            moved > completed
                && crate::business::rule_keys(&worker)
                    .unwrap()
                    .contains(&r.key)
        );
        r.revision = 3;
        r.enabled = false;
        save_rule(&desktop, &r, Some(2)).unwrap();
        let paused = revision();
        assert!(paused > moved && crate::business::rule_keys(&worker).unwrap().is_empty());
        remove_rule(&desktop, &r.id, 3).unwrap();
        assert!(revision() > paused);
    }

    #[test]
    fn empty_notification_queue_does_not_need_the_writer_lock() {
        let root =
            std::env::temp_dir().join(format!("souldesk-empty-queue-{}", uuid::Uuid::new_v4()));
        let desktop = Store::open(root.clone()).unwrap();
        let worker = Store::open_market_worker(root, "market-notice").unwrap();
        worker
            .db
            .lock()
            .unwrap()
            .busy_timeout(std::time::Duration::ZERO)
            .unwrap();
        let mut db = desktop.db.lock().unwrap();
        let _writer = db
            .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)
            .unwrap();
        assert!(pending_deliveries(&worker, || panic!("空队列不需要校时"))
            .unwrap()
            .is_empty());
    }

    #[test]
    fn no_source_clock_only_allows_user_requested_notification_retries() {
        let root =
            std::env::temp_dir().join(format!("souldesk-retry-offline-{}", uuid::Uuid::new_v4()));
        let store = Store::open(root.clone()).unwrap();
        let r = Rule {
            mode: Mode::Repeat,
            ..rule()
        };
        save_rule(&store, &r, None).unwrap();
        let mut engine = Engine::default();
        let [ordinary, manual] = [0, 20_000].map(|t| {
            let (q, c) = quote(&r, "100", t);
            engine.process(&store, &q, c).unwrap().remove(0)
        });
        let channel = Channel::Notification;
        assert!(claim_delivery(&store, &manual.id, channel).unwrap());
        finish_delivery(&store, &manual.id, channel, Err("上次失败".into())).unwrap();
        retry_delivery(&store, &manual.id, channel).unwrap();
        drop(store);
        let store = Store::open(root).unwrap();
        let jobs = pending_deliveries(&store, || None).unwrap();
        assert_eq!(jobs.len(), 1);
        assert_eq!(jobs[0].id, manual.id);
        assert!(claim_delivery(&store, &manual.id, channel).unwrap());
        assert!(!claim_delivery(&store, &manual.id, channel).unwrap());
        finish_delivery(&store, &manual.id, channel, Ok(())).unwrap();
        assert!(pending_deliveries(&store, || None).unwrap().is_empty());
        assert_eq!(
            list_events(&store, 0, 10).unwrap()[1]["notification"],
            "pending"
        );
        assert!(
            pending_deliveries(&store, || Some(ordinary.created_utc_ms + 120_001))
                .unwrap()
                .is_empty()
        );
        let history = list_events(&store, 0, 10).unwrap();
        assert_eq!(history.len(), 2);
        assert_eq!(history[0]["notification"], "sent");
        assert_eq!(history[1]["notification"], "expired");
    }

    #[test]
    fn delivery_outcomes_retry_without_creating_a_new_price_event() {
        let root = std::env::temp_dir().join(format!("souldesk-outcome-{}", uuid::Uuid::new_v4()));
        let store = Store::open(root).unwrap();
        let r = rule();
        save_rule(&store, &r, None).unwrap();
        let (q, c) = quote(&r, "100", 0);
        let event = Engine::default().process(&store, &q, c).unwrap().remove(0);
        assert!(claim_delivery(&store, &event.id, Channel::Notification).unwrap());
        finish_delivery(
            &store,
            &event.id,
            Channel::Notification,
            Err("受控拒绝".into()),
        )
        .unwrap();
        assert!(retry_delivery(&store, &event.id, Channel::Notification).is_ok());
        assert!(claim_delivery(&store, &event.id, Channel::Notification).unwrap());
        finish_delivery(&store, &event.id, Channel::Notification, Ok(())).unwrap();
        assert!(retry_delivery(&store, &event.id, Channel::Notification).is_err());
        assert!(retry_delivery(&store, &event.id, Channel::Sound).is_err());
        let events = list_events(&store, 0, 20).unwrap();
        assert_eq!(events.len(), 1);
        assert_eq!(events[0]["notification"], "sent");
        assert_eq!(events[0]["notificationAttempts"], 2);
    }
    #[test]
    fn expired_queue_is_retained_and_rule_delete_checks_revision() {
        let root = std::env::temp_dir().join(format!("souldesk-expired-{}", uuid::Uuid::new_v4()));
        let store = Store::open(root).unwrap();
        let r = rule();
        save_rule(&store, &r, None).unwrap();
        let (q, c) = quote(&r, "100", 0);
        Engine::default().process(&store, &q, c).unwrap();
        assert!(
            pending_deliveries(&store, || Some(c.clock.utc_ms + 120_001))
                .unwrap()
                .is_empty()
        );
        assert_eq!(
            list_events(&store, 0, 20).unwrap()[0]["notification"],
            "expired"
        );
        assert!(remove_rule(&store, &r.id, 2).is_err());
        remove_rule(&store, &r.id, 1).unwrap();
        assert!(list_rules(&store).unwrap().is_empty());
        assert_eq!(list_events(&store, 0, 20).unwrap().len(), 1);
    }
    fn rule() -> Rule {
        Rule {
            condition: Default::default(),
            notification_channel: Default::default(),
            id: uuid::Uuid::new_v4().to_string(),
            revision: 1,
            name: "持久化测试".into(),
            key: MarketKey::binance("BTCUSDT", PriceKind::Mark),
            direction: Direction::Up,
            threshold: "100".into(),
            mode: Mode::Once,
            cooldown_ms: 10_000,
            enabled: true,
            notification: true,
            sound: false,
        }
    }
    fn quote(r: &Rule, p: &str, t: u64) -> (Observation, Context) {
        (
            Observation {
                key: r.key.clone(),
                price: p.into(),
                source_utc_ms: 1_700_000_000_000 + t,
                received_mono_ms: t,
                generation: 1,
                ordinal: t + 1,
                recovered: false,
                valid: true,
            },
            Context {
                clock: Clock {
                    utc_ms: 1_700_000_000_000 + t,
                    mono_ms: t,
                },
                generation: 1,
                source_now_utc_ms: 1_700_000_000_000 + t,
            },
        )
    }
    #[test]
    fn old_json_and_notification_channel_edits_preserve_trigger_state() {
        let legacy = serde_json::to_value(rule()).unwrap();
        assert!(legacy.get("condition").is_none() && legacy.get("notificationChannel").is_none());
        let legacy: Rule = serde_json::from_value(legacy).unwrap();
        assert_eq!(legacy.condition, alerts::Condition::Reach);
        assert_eq!(
            legacy.notification_channel,
            alerts::NotificationChannel::Windows
        );

        let root =
            std::env::temp_dir().join(format!("souldesk-alert-channel-{}", uuid::Uuid::new_v4()));
        let store = Store::open(root).unwrap();
        let mut crossing = Rule {
            condition: alerts::Condition::Cross,
            cooldown_ms: 0,
            ..legacy
        };
        save_rule(&store, &crossing, None).unwrap();
        let mut engine = Engine::default();
        let (observation, context) = quote(&crossing, "99", 0);
        assert!(engine
            .process(&store, &observation, context)
            .unwrap()
            .is_empty());
        crossing.revision += 1;
        crossing.notification_channel = alerts::NotificationChannel::Island;
        save_rule(&store, &crossing, Some(1)).unwrap();
        let (observation, context) = quote(&crossing, "100", 100);
        let events = engine.process(&store, &observation, context).unwrap();
        assert_eq!(events.len(), 1);
        let event = notification_event(&store, &events[0].id).unwrap();
        assert_eq!(event.reason, alerts::Reason::Crossed);
        assert_eq!(
            event.notification_channel,
            alerts::NotificationChannel::Island
        );
        assert_eq!(event.revision, 2);
    }

    #[test]
    fn state_and_event_commit_together_and_once_does_not_replay_on_restart() {
        let root =
            std::env::temp_dir().join(format!("souldesk-alert-store-{}", uuid::Uuid::new_v4()));
        let store = Store::open(root.clone()).unwrap();
        let r = rule();
        save_rule(&store, &r, None).unwrap();
        let mut engine = Engine::default();
        let (q, c) = quote(&r, "100", 0);
        assert_eq!(engine.process(&store, &q, c).unwrap().len(), 1);
        assert_eq!(list_events(&store, 0, 20).unwrap().len(), 1);
        drop(store);
        let store = Store::open(root).unwrap();
        let mut engine = Engine::default();
        let (q, c) = quote(&r, "101", 20_000);
        assert!(engine.process(&store, &q, c).unwrap().is_empty());
        assert_eq!(list_events(&store, 0, 20).unwrap().len(), 1);
    }
    #[test]
    fn failed_event_insert_rolls_back_state_and_does_not_advance_runtime_cache() {
        let root =
            std::env::temp_dir().join(format!("souldesk-alert-rollback-{}", uuid::Uuid::new_v4()));
        let store = Store::open(root).unwrap();
        let r = rule();
        save_rule(&store, &r, None).unwrap();
        let mut engine = Engine::default();
        let (q, c) = quote(&r, "99", 0);
        engine.process(&store, &q, c).unwrap();
        store.db.lock().unwrap().execute_batch("CREATE TRIGGER reject_alert_event BEFORE INSERT ON alert_events BEGIN SELECT RAISE(ABORT,'受控写入失败'); END;").unwrap();
        let (q, c) = quote(&r, "100", 1);
        assert!(engine.process(&store, &q, c).is_err());
        assert_eq!(list_rules(&store).unwrap()[0].1.sequence, 0);
        assert!(list_events(&store, 0, 20).unwrap().is_empty());
        store
            .db
            .lock()
            .unwrap()
            .execute_batch("DROP TRIGGER reject_alert_event;")
            .unwrap();
        assert_eq!(engine.process(&store, &q, c).unwrap().len(), 1);
    }
    #[test]
    fn stale_editor_is_rejected_and_description_edit_preserves_completed_state() {
        let root =
            std::env::temp_dir().join(format!("souldesk-alert-revision-{}", uuid::Uuid::new_v4()));
        let store = Store::open(root).unwrap();
        let mut r = rule();
        save_rule(&store, &r, None).unwrap();
        let mut engine = Engine::default();
        let (q, c) = quote(&r, "100", 0);
        engine.process(&store, &q, c).unwrap();
        r.revision = 2;
        r.name = "新名称".into();
        save_rule(&store, &r, Some(1)).unwrap();
        assert!(list_rules(&store).unwrap()[0].1.completed);
        assert!(save_rule(&store, &r, Some(1)).is_err());
        assert_eq!(list_events(&store, 0, 20).unwrap().len(), 1);
    }
    #[test]
    fn delivery_claims_are_atomic_and_crash_recovery_keeps_uncertain_outcomes() {
        let root =
            std::env::temp_dir().join(format!("souldesk-alert-delivery-{}", uuid::Uuid::new_v4()));
        let store = Store::open(root.clone()).unwrap();
        let r = rule();
        save_rule(&store, &r, None).unwrap();
        let mut engine = Engine::default();
        let (q, c) = quote(&r, "100", 0);
        let event = engine.process(&store, &q, c).unwrap().remove(0);
        assert!(claim_delivery(&store, &event.id, Channel::Notification).unwrap());
        assert!(!claim_delivery(&store, &event.id, Channel::Notification).unwrap());
        assert!(!claim_delivery(&store, &event.id, Channel::Sound).unwrap());
        // 旧库的独立声音任务只在取得递送进程身份后收尾，不依赖校时或下一次队列轮询。
        store
            .db
            .lock()
            .unwrap()
            .execute(
                "UPDATE alert_events SET sound='pending',sound_error='旧任务' WHERE id=?1",
                [&event.id],
            )
            .unwrap();
        drop(store);
        let store = Store::open_desktop(root.clone(), true).unwrap();
        assert_eq!(list_events(&store, 0, 20).unwrap()[0]["sound"], "pending");
        let notice = Store::open_market_worker(root, "market-notice").unwrap();
        Store::recover_market_deliveries(&notice.db.lock().unwrap()).unwrap();
        let events = list_events(&store, 0, 20).unwrap();
        assert_eq!(events[0]["notification"], "unknown");
        assert_eq!(events[0]["sound"], "suppressed");
        assert!(events[0]["soundError"].is_null());
        assert!(!claim_delivery(&store, &event.id, Channel::Notification).unwrap());
    }

    #[test]
    fn history_cleanup_protects_active_deliveries_and_keeps_rules_and_new_events() {
        let root =
            std::env::temp_dir().join(format!("souldesk-alert-history-{}", uuid::Uuid::new_v4()));
        let store = Store::open(root.clone()).unwrap();
        let r = Rule {
            mode: Mode::Repeat,
            ..rule()
        };
        save_rule(&store, &r, None).unwrap();
        assert_eq!(history_settings(&store, None).unwrap(), json!({"days":3}));
        assert!(history_settings(&store, Some(&json!(0))).is_err());

        let mut engine = Engine::default();
        let mut trigger = |t| {
            let (q, c) = quote(&r, "100", t);
            engine.process(&store, &q, c).unwrap().remove(0)
        };
        let old = trigger(0);
        let active = trigger(20_000);
        let pending = trigger(40_000);
        let recent = trigger(4 * DAY_MS);
        for event in [&old, &active, &recent] {
            assert!(claim_delivery(&store, &event.id, Channel::Notification).unwrap());
            finish_delivery(&store, &event.id, Channel::Notification, Ok(())).unwrap();
        }
        prune_history(&store, recent.created_utc_ms, &[&active.id], None).unwrap();
        assert!(notification_event(&store, &old.id).is_err());
        assert!(notification_event(&store, &active.id).is_ok());
        assert_eq!(list_events(&store, 0, 20).unwrap().len(), 1);

        assert_eq!(clear_history(&store).unwrap(), 1);
        assert!(list_events(&store, 0, 20).unwrap().is_empty());
        assert!(notification_event(&store, &recent.id).is_ok());
        assert!(claim_delivery(&store, &pending.id, Channel::Notification).unwrap());
        finish_delivery(&store, &pending.id, Channel::Notification, Ok(())).unwrap();
        let after_clear = trigger(4 * DAY_MS + 20_000);
        assert_eq!(after_clear.sequence, 5);
        assert_eq!(list_events(&store, 0, 20).unwrap()[0]["id"], after_clear.id);
        assert_eq!(list_rules(&store).unwrap()[0].1.sequence, 5);
        assert_eq!(
            history_settings(&store, Some(&json!(7))).unwrap(),
            json!({"days":7})
        );
        assert_eq!(
            history_settings(&store, Some(&Value::Null)).unwrap(),
            json!({"days":null})
        );
        drop(store);

        let store = Store::open(root).unwrap();
        assert_eq!(
            history_settings(&store, None).unwrap(),
            json!({"days":null})
        );
        prune_history(&store, recent.created_utc_ms + 8 * DAY_MS, &[], None).unwrap();
        assert!(notification_event(&store, &active.id).is_err());
        assert!(notification_event(&store, &pending.id).is_err());
        assert_eq!(list_events(&store, 0, 20).unwrap()[0]["id"], after_clear.id);
    }

    #[test]
    fn history_count_cleanup_keeps_live_notice_targets_and_expires_stale_deliveries() {
        let root =
            std::env::temp_dir().join(format!("souldesk-history-count-{}", uuid::Uuid::new_v4()));
        let store = Store::open(root).unwrap();
        history_settings(&store, Some(&Value::Null)).unwrap();
        let r = Rule {
            mode: Mode::Repeat,
            ..rule()
        };
        save_rule(&store, &r, None).unwrap();
        let mut engine = Engine::default();
        let [expired, active, sending, latest] = [0, 20_000, 40_000, 150_000].map(|t| {
            let (q, c) = quote(&r, "100", t);
            engine.process(&store, &q, c).unwrap().remove(0)
        });
        assert!(claim_delivery(&store, &active.id, Channel::Notification).unwrap());
        finish_delivery(&store, &active.id, Channel::Notification, Ok(())).unwrap();
        assert!(claim_delivery(&store, &sending.id, Channel::Notification).unwrap());
        {
            let mut db = store.db.lock().unwrap();
            let tx = db.transaction().unwrap();
            for index in 1..=HISTORY_LIMIT {
                insert_event(
                    &tx,
                    &AlertEvent {
                        id: uuid::Uuid::new_v4().to_string(),
                        sequence: latest.sequence + index,
                        notification: false,
                        ..latest.clone()
                    },
                )
                .unwrap();
            }
            tx.commit().unwrap();
        }
        let now = latest.created_utc_ms;
        prune_history(&store, now, &[&active.id], None).unwrap();
        assert!(notification_event(&store, &expired.id).is_ok());
        prune_history(&store, now, &[&active.id], Some(now)).unwrap();
        assert!(notification_event(&store, &expired.id).is_err());
        assert!(notification_event(&store, &active.id).is_ok());
        assert!(notification_event(&store, &sending.id).is_ok());
        assert_eq!(list_events(&store, HISTORY_LIMIT - 1, 20).unwrap().len(), 1);
        assert!(list_events(&store, HISTORY_LIMIT, 20).unwrap().is_empty());
    }
}
