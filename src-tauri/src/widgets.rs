use crate::store::{err, AppResult, Store};
use rusqlite::{params, OptionalExtension};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::{
    collections::{HashMap, HashSet},
    io::{Cursor, Read},
    path::{Component, Path, PathBuf},
    sync::{Arc, Mutex},
    time::Instant,
};
use uuid::Uuid;

#[derive(Clone, Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Manifest {
    pub schema_version: u32,
    pub id: String,
    pub name: String,
    pub version: String,
    pub host_api_major: u32,
    pub entry: String,
    pub default_size: Size,
    pub min_size: Size,
    pub capabilities: Vec<String>,
    pub settings_schema: Value,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub load_check: Option<u32>,
}
#[derive(Clone, Deserialize, Serialize)]
pub struct Size {
    pub width: u32,
    pub height: u32,
}

pub fn safe_path(path: &str) -> bool {
    !path.is_empty()
        && !path.contains(['\\', ':', '\0', '%'])
        && !path.starts_with('/')
        && Path::new(path)
            .components()
            .all(|c| matches!(c, Component::Normal(_)))
        && path.split('/').all(|s| {
            !s.is_empty()
                && s != "."
                && s != ".."
                && !s.ends_with(['.', ' '])
                && !matches!(
                    s.split('.')
                        .next()
                        .unwrap_or("")
                        .to_ascii_uppercase()
                        .as_str(),
                    "CON"
                        | "PRN"
                        | "AUX"
                        | "NUL"
                        | "COM1"
                        | "COM2"
                        | "COM3"
                        | "COM4"
                        | "COM5"
                        | "COM6"
                        | "COM7"
                        | "COM8"
                        | "COM9"
                        | "LPT1"
                        | "LPT2"
                        | "LPT3"
                        | "LPT4"
                        | "LPT5"
                        | "LPT6"
                        | "LPT7"
                        | "LPT8"
                        | "LPT9"
                )
        })
}

fn validate_manifest(m: &Manifest) -> AppResult<()> {
    if m.load_check.is_some_and(|v| v != 1) {
        return Err("VERSION_INCOMPATIBLE: 不支持的试加载握手版本".into());
    }
    if m.schema_version != 1 || m.host_api_major != 1 {
        return Err("VERSION_INCOMPATIBLE: 只支持宿主接口 v1".into());
    }
    if m.id.len() > 80
        || !m.id.contains('.')
        || !m
            .id
            .bytes()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == b'.' || c == b'-')
        || m.id.split('.').any(str::is_empty)
    {
        return Err("INVALID_ARGUMENT: 组件标识无效".into());
    }
    if m.version.split('.').count() != 3
        || !m
            .version
            .split('.')
            .all(|s| !s.is_empty() && s.bytes().all(|c| c.is_ascii_digit()))
    {
        return Err("INVALID_ARGUMENT: 需要三段数字版本".into());
    }
    version(&m.version).map_err(|_| "INVALID_ARGUMENT: 版本段超出支持范围".to_owned())?;
    if m.name.trim().is_empty()
        || m.name.len() > 128
        || !safe_path(&m.entry)
        || !m.entry.starts_with("dist/")
        || !m.entry.ends_with(".html")
    {
        return Err("INVALID_ARGUMENT: 名称或入口无效".into());
    }
    crate::asset_permissions::validate(&m.capabilities)?;
    crate::clipboard_host::validate_permissions(&m.id, &m.capabilities)?;
    if m.id != crate::cloud_workbench::COMPONENT_ID
        && m.capabilities.iter().any(|name| {
            matches!(
                name.as_str(),
                crate::cloud_workbench::CAPABILITY
                    | crate::cloud_workbench::WAKE
                    | crate::cloud_workbench::MANAGE
            )
        })
    {
        return Err("只有云服务器工作台组件可声明本机云服务器权限".into());
    }
    if m.id != "local.souldesk.website-favorites"
        && m.capabilities
            .iter()
            .any(|cap| cap == crate::component_registry::WEBSITE_VERIFY)
    {
        return Err("CAPABILITY_DENIED: 验证窗口权限仅供网站收藏夹使用".into());
    }
    if m.capabilities.iter().any(|name| name == "documents.user")
        && m.capabilities.iter().any(|name| {
            matches!(
                name.as_str(),
                "documents.open" | "documents.save" | "documents.drop"
            )
        })
    {
        return Err("CAPABILITY_DENIED: 旧文档权限不能与细分文档权限混用".into());
    }
    if m.capabilities
        .iter()
        .any(|name| name == crate::component_registry::LEGACY_CONTENT_READ)
        && m.capabilities
            .iter()
            .any(|name| crate::component_registry::is_scoped_content_capability(name))
    {
        return Err("CAPABILITY_DENIED: 旧公开内容权限不能与细分来源或HTTPS图片权限混用".into());
    }
    if m.capabilities
        .iter()
        .any(|name| !crate::component_registry::known_capability(name))
    {
        return Err("CAPABILITY_DENIED: 未知能力".into());
    }
    if m.capabilities
        .iter()
        .any(|c| c == crate::job_protocol::CAPABILITY)
        && m.id != crate::job_protocol::PACKAGE
    {
        return Err("CAPABILITY_DENIED: AI直聘能力只用于固定组件".into());
    }
    if m.capabilities
        .iter()
        .any(|c| c == crate::pomodoro_window::CAPABILITY)
        && (m.id != crate::pomodoro_window::PACKAGE
            || !m.capabilities.iter().any(|c| c == "focus.pomodoro"))
    {
        return Err("CAPABILITY_DENIED: 专用窗能力仅用于声明计时能力的固定番茄组件".into());
    }
    if !(120..=1600).contains(&m.min_size.width)
        || !(80..=1200).contains(&m.min_size.height)
        || m.default_size.width < m.min_size.width
        || m.default_size.height < m.min_size.height
        || m.default_size.width > 1600
        || m.default_size.height > 1200
    {
        return Err("INVALID_ARGUMENT: 尺寸无效".into());
    }
    validate_schema(&m.settings_schema)?;
    Ok(())
}

fn validate_schema(schema: &Value) -> AppResult<()> {
    if schema.to_string().len() > 16 * 1024
        || schema["type"] != "object"
        || schema["additionalProperties"] != false
        || !schema["properties"].is_object()
    {
        return Err(
            "INVALID_ARGUMENT: 配置结构需要 object/properties/additionalProperties=false".into(),
        );
    }
    let allowed = ["type", "properties", "additionalProperties", "required"];
    if schema
        .as_object()
        .unwrap()
        .keys()
        .any(|k| !allowed.contains(&k.as_str()))
    {
        return Err("INVALID_ARGUMENT: 不支持的配置结构字段".into());
    }
    let properties = schema["properties"].as_object().unwrap();
    if properties.len() > 64 {
        return Err("INVALID_ARGUMENT: 配置属性最多 64 项".into());
    }
    if let Some(required) = schema.get("required") {
        let names = required
            .as_array()
            .ok_or("INVALID_ARGUMENT: required 必须是名称数组")?;
        let mut unique = HashSet::new();
        for value in names {
            let name = value
                .as_str()
                .ok_or("INVALID_ARGUMENT: required 需要字符串名称")?;
            if !properties.contains_key(name) || !unique.insert(name) {
                return Err("INVALID_ARGUMENT: required 包含未知或重复属性".into());
            }
        }
    }
    for p in properties.values() {
        if !["boolean", "string", "number", "integer"].contains(&p["type"].as_str().unwrap_or(""))
            || p.as_object().is_none_or(|o| {
                o.keys().any(|k| {
                    ![
                        "type",
                        "default",
                        "title",
                        "minimum",
                        "maximum",
                        "maxLength",
                    ]
                    .contains(&k.as_str())
                })
            })
        {
            return Err("INVALID_ARGUMENT: 只支持已公布的基本配置类型和约束".into());
        }
        let numeric = p["type"] == "number" || p["type"] == "integer";
        if p.get("title").is_some_and(|v| !v.is_string())
            || p.get("maxLength")
                .is_some_and(|v| p["type"] != "string" || v.as_u64().is_none())
            || ["minimum", "maximum"]
                .iter()
                .any(|key| p.get(key).is_some_and(|v| !numeric || !v.is_number()))
            || p["minimum"]
                .as_f64()
                .zip(p["maximum"].as_f64())
                .is_some_and(|(min, max)| min > max)
        {
            return Err("INVALID_ARGUMENT: 配置约束的类型或范围无效".into());
        }
    }
    // 默认值由宿主显式生成；本契约要求新实例立即具有有效配置。
    validate_settings(schema, &default_settings(schema))
}

fn default_settings(schema: &Value) -> Value {
    Value::Object(
        schema["properties"]
            .as_object()
            .unwrap()
            .iter()
            .filter_map(|(name, property)| {
                property
                    .get("default")
                    .map(|value| (name.clone(), value.clone()))
            })
            .collect(),
    )
}
pub fn initial_settings(manifest: &Manifest) -> Value {
    default_settings(&manifest.settings_schema)
}

pub fn validate_settings(schema: &Value, settings: &Value) -> AppResult<()> {
    if settings.to_string().len() > 16 * 1024 {
        return Err("INVALID_ARGUMENT: 配置超过 16 KiB".into());
    }
    let settings = settings
        .as_object()
        .ok_or("INVALID_ARGUMENT: 配置应为对象")?;
    let props = schema["properties"]
        .as_object()
        .ok_or("INVALID_ARGUMENT: 配置结构无效")?;
    for (k, v) in settings {
        let p = props.get(k).ok_or("INVALID_ARGUMENT: 未知配置项")?;
        let valid = match p["type"].as_str().unwrap_or("") {
            "boolean" => v.is_boolean(),
            "string" => v.as_str().is_some_and(|s| {
                s.chars().count() <= p["maxLength"].as_u64().unwrap_or(256) as usize
            }),
            "number" => v.is_number(),
            // 普通配置跨 JavaScript 消息桥传输，限制在其安全整数范围内；不用于价格。
            "integer" => v.as_f64().is_some_and(|n| {
                n.is_finite() && n.fract() == 0.0 && n.abs() <= 9_007_199_254_740_991.0
            }),
            _ => false,
        };
        if !valid
            || v.as_f64().is_some_and(|n| {
                p["minimum"].as_f64().is_some_and(|min| n < min)
                    || p["maximum"].as_f64().is_some_and(|max| n > max)
            })
        {
            return Err(format!("INVALID_ARGUMENT: 配置项 {k} 无效"));
        }
    }
    if schema["required"].as_array().is_some_and(|a| {
        a.iter()
            .any(|k| k.as_str().is_none_or(|k| !settings.contains_key(k)))
    }) {
        return Err("INVALID_ARGUMENT: 缺少必要配置".into());
    }
    Ok(())
}

#[derive(Clone)]
pub struct StagedPackage {
    pub manifest: Manifest,
    pub digest: String,
    pub directory: PathBuf,
    previous_digest: Option<String>,
    pub instances: Vec<(String, String, String)>,
}

pub(crate) fn version(value: &str) -> AppResult<Vec<u64>> {
    value
        .split('.')
        .map(|s| s.parse::<u64>().map_err(err))
        .collect()
}

pub fn compatible_settings(schema: &Value, old: &str) -> AppResult<Value> {
    let mut settings: Value = serde_json::from_str(old).map_err(err)?;
    let object = settings
        .as_object_mut()
        .ok_or("原配置不是对象，拒绝自动升级")?;
    for (name, value) in default_settings(schema).as_object().unwrap() {
        object.entry(name).or_insert_with(|| value.clone());
    }
    validate_settings(schema, &settings)
        .map_err(|e| format!("VERSION_INCOMPATIBLE: 旧配置无法兼容新版本，原版已保留：{e}"))?;
    Ok(settings)
}
impl StagedPackage {
    pub fn unchanged(&self) -> bool {
        self.previous_digest.as_deref() == Some(self.digest.as_str())
    }
}

fn static_resource(path: &str) -> bool {
    Path::new(path)
        .extension()
        .and_then(|s| s.to_str())
        .is_some_and(|ext| {
            matches!(
                ext.to_ascii_lowercase().as_str(),
                "html"
                    | "css"
                    | "js"
                    | "mjs"
                    | "json"
                    | "svg"
                    | "png"
                    | "jpg"
                    | "jpeg"
                    | "gif"
                    | "webp"
                    | "avif"
                    | "ico"
                    | "woff"
                    | "woff2"
                    | "ttf"
                    | "otf"
                    | "txt"
                    | "map"
                    | "mp3"
                    | "wav"
                    | "m4a"
            )
        })
}

fn monitor_html(bytes: Vec<u8>, source: &str) -> AppResult<Vec<u8>> {
    let mut html = String::from_utf8(bytes).map_err(err)?;
    let start = html
        .find(|c: char| !c.is_whitespace() && c != '\u{feff}')
        .unwrap_or(0);
    let insert = if html[start..].to_ascii_lowercase().starts_with("<!doctype") {
        html[start..]
            .find('>')
            .map(|i| start + i + 1)
            .ok_or("HTML文档声明不完整")?
    } else {
        0
    };
    html.insert_str(insert, &format!("<script src=\"{source}\"></script>"));
    Ok(html.into_bytes())
}

pub(crate) const MAX_PACKAGE_BYTES: usize = 20 * 1024 * 1024;

pub fn stage(store: &Store, path: &Path) -> AppResult<StagedPackage> {
    if std::fs::metadata(path).map_err(err)?.len() > MAX_PACKAGE_BYTES as u64 {
        return Err("INVALID_ARGUMENT: 压缩包超过 20 MiB".into());
    }
    let bytes = std::fs::read(path).map_err(err)?;
    stage_bytes(store, bytes)
}

pub fn stage_bytes(store: &Store, bytes: Vec<u8>) -> AppResult<StagedPackage> {
    stage_bytes_checked(store, bytes, None, |_| Ok(()))
}

pub(crate) fn stage_bytes_checked(
    store: &Store,
    bytes: Vec<u8>,
    expected_local_digest: Option<&str>,
    check: impl FnOnce(&Manifest) -> AppResult<()>,
) -> AppResult<StagedPackage> {
    if bytes.len() > MAX_PACKAGE_BYTES {
        return Err("INVALID_ARGUMENT: 压缩包超过 20 MiB".into());
    }
    let digest = format!("{:x}", Sha256::digest(&bytes));
    let mut archive = zip::ZipArchive::new(Cursor::new(bytes)).map_err(err)?;
    if archive.len() > 256 {
        return Err("INVALID_ARGUMENT: 文件项超过 256".into());
    }
    let mut files = HashMap::new();
    let mut seen = HashSet::new();
    let mut total = 0_u64;
    for i in 0..archive.len() {
        let mut f = archive.by_index(i).map_err(err)?;
        let name = f.name().to_owned();
        if !safe_path(name.trim_end_matches('/'))
            || f.unix_mode().is_some_and(|m| m & 0o170000 == 0o120000)
            || !seen.insert(name.to_ascii_lowercase())
        {
            return Err("INVALID_ARGUMENT: 越界、链接或重名路径".into());
        }
        total = total
            .checked_add(f.size())
            .ok_or("INVALID_ARGUMENT: 展开大小溢出")?;
        if total > 50 * 1024 * 1024 {
            return Err("INVALID_ARGUMENT: 展开后超过 50 MiB".into());
        }
        if !f.is_dir() {
            if name != "manifest.json" && (!name.starts_with("dist/") || !static_resource(&name)) {
                return Err("INVALID_ARGUMENT: 只接受 manifest.json 和 dist/".into());
            }
            let limit = f.size() + 1;
            let mut data = Vec::new();
            (&mut f).take(limit).read_to_end(&mut data).map_err(err)?;
            if data.len() as u64 >= limit {
                return Err("INVALID_ARGUMENT: 文件长度不符".into());
            }
            files.insert(name, data);
        }
    }
    let m: Manifest = serde_json::from_slice(
        files
            .get("manifest.json")
            .ok_or("INVALID_ARGUMENT: 缺少清单")?,
    )
    .map_err(err)?;
    validate_manifest(&m)?;
    check(&m)?;
    if !files.contains_key(&m.entry) {
        return Err("INVALID_ARGUMENT: 缺少入口文件".into());
    }
    if files.contains_key("dist/__souldesk_runtime.js") {
        return Err("INVALID_ARGUMENT: 使用了宿主保留资源名".into());
    }
    let db = store.db.lock().map_err(err)?;
    let previous: Option<(String, String, String)> = db
        .query_row(
            "SELECT digest,manifest,directory FROM widget_packages WHERE id=?1",
            [&m.id],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )
        .optional()
        .map_err(err)?;
    if expected_local_digest.is_some_and(|expected| {
        previous.as_ref().map(|(digest, _, _)| digest.as_str()) != Some(expected)
    }) {
        return Err("CONFLICT: 已安装组件发生变化，请重新检查更新".into());
    }
    if let Some((old_digest, old_manifest, old_directory)) = &previous {
        if old_digest == &digest {
            return Ok(StagedPackage {
                manifest: m,
                digest,
                directory: old_directory.into(),
                previous_digest: Some(old_digest.clone()),
                instances: Vec::new(),
            });
        }
        let old: Manifest = serde_json::from_str(old_manifest).map_err(err)?;
        if version(&m.version)? <= version(&old.version)? {
            return Err(
                "VERSION_INCOMPATIBLE: 只接受更高版本；相同版本的不同内容或降级不会覆盖原包".into(),
            );
        }
        let mut query = db
            .prepare("SELECT settings FROM widget_instances WHERE package_id=?1")
            .map_err(err)?;
        for settings in query
            .query_map([&m.id], |r| r.get::<_, String>(0))
            .map_err(err)?
        {
            compatible_settings(&m.settings_schema, &settings.map_err(err)?)?;
        }
    }
    let instances = {
        let mut query = db
            .prepare(
                "SELECT id,settings,storage FROM widget_instances WHERE package_id=?1 ORDER BY id",
            )
            .map_err(err)?;
        let rows = query
            .query_map([&m.id], |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, String>(2)?,
                ))
            })
            .map_err(err)?;
        rows.collect::<Result<Vec<_>, _>>().map_err(err)?
    };
    drop(db);
    // 不可变目录：失败只留下未登记目录，不覆盖旧包或清理用户文件。
    let directory =
        store
            .root
            .join("widgets")
            .join(&m.id)
            .join(format!("{}-{}", m.version, Uuid::new_v4()));
    std::fs::create_dir_all(&directory).map_err(err)?;
    for (name, data) in files {
        let path = directory.join(name);
        std::fs::create_dir_all(path.parent().unwrap()).map_err(err)?;
        std::fs::write(path, data).map_err(err)?;
    }
    store.db.lock().map_err(err)?.execute(
        "INSERT OR IGNORE INTO widget_versions(package_id,digest,manifest,directory,created) VALUES(?1,?2,?3,?4,?5)",
        params![m.id,digest,serde_json::to_string(&m).map_err(err)?,directory.to_str().ok_or("路径编码无效")?,crate::store::now_ms()]).map_err(err)?;
    Ok(StagedPackage {
        manifest: m,
        digest,
        directory,
        previous_digest: previous.map(|p| p.0),
        instances,
    })
}

pub fn activate(store: &Store, staged: &StagedPackage) -> AppResult<Manifest> {
    let mut db = store.db.lock().map_err(err)?;
    let tx = db
        .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)
        .map_err(err)?;
    let current: Option<String> = tx
        .query_row(
            "SELECT digest FROM widget_packages WHERE id=?1",
            [&staged.manifest.id],
            |r| r.get(0),
        )
        .optional()
        .map_err(err)?;
    if current != staged.previous_digest {
        return Err("CONFLICT: 组件版本已经变化，请重新导入".into());
    }
    if staged.previous_digest.as_deref() == Some(staged.digest.as_str()) {
        return Ok(staged.manifest.clone());
    }
    let current_instances = {
        let mut query = tx
            .prepare(
                "SELECT id,settings,storage FROM widget_instances WHERE package_id=?1 ORDER BY id",
            )
            .map_err(err)?;
        let rows = query
            .query_map([&staged.manifest.id], |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, String>(2)?,
                ))
            })
            .map_err(err)?;
        rows.collect::<Result<Vec<_>, _>>().map_err(err)?
    };
    if current_instances != staged.instances {
        return Err("CONFLICT: 试加载期间实例或配置已变化，请重新导入".into());
    }
    if let Some(previous) = &staged.previous_digest {
        for (id, settings, storage) in &current_instances {
            tx.execute("INSERT INTO widget_upgrade_snapshots(package_id,from_digest,to_digest,instance_id,settings,storage,created) VALUES(?1,?2,?3,?4,?5,?6,?7)",params![staged.manifest.id,previous,staged.digest,id,settings,storage,crate::store::now_ms()]).map_err(err)?;
        }
    }
    let updated = {
        let mut query = tx
            .prepare("SELECT id,settings FROM widget_instances WHERE package_id=?1")
            .map_err(err)?;
        let rows = query
            .query_map([&staged.manifest.id], |r| {
                Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))
            })
            .map_err(err)?;
        let mut values = Vec::new();
        for row in rows {
            let (id, settings) = row.map_err(err)?;
            values.push((
                id,
                compatible_settings(&staged.manifest.settings_schema, &settings)?,
            ));
        }
        values
    };
    for (id, settings) in updated {
        tx.execute(
            "UPDATE widget_instances SET settings=?1 WHERE id=?2",
            params![settings.to_string(), id],
        )
        .map_err(err)?;
    }
    tx.execute("INSERT INTO widget_packages(id,manifest,directory,digest) VALUES(?1,?2,?3,?4) ON CONFLICT(id) DO UPDATE SET manifest=excluded.manifest,directory=excluded.directory,digest=excluded.digest",
        params![staged.manifest.id,serde_json::to_string(&staged.manifest).map_err(err)?,staged.directory.to_str().ok_or("路径编码无效")?,staged.digest]).map_err(err)?;
    tx.commit().map_err(err)?;
    Ok(staged.manifest.clone())
}

pub fn activate_sessions(
    store: &Store,
    sessions: &Sessions,
    staged: &StagedPackage,
) -> AppResult<Manifest> {
    let mut sessions = sessions.0.lock().map_err(err)?;
    let manifest = activate(store, staged)?;
    if staged.previous_digest.as_deref() != Some(staged.digest.as_str()) {
        sessions.retain(|_, s| !staged.instances.iter().any(|i| i.0 == s.instance));
    }
    Ok(manifest)
}

// 核心回归用；桌面入口必须经 packages::install 的真实受限试加载。
#[cfg(test)]
pub fn import(store: &Store, path: &Path) -> AppResult<Manifest> {
    activate(store, &stage(store, path)?)
}

pub fn create_instance(store: &Store, package_id: &str) -> AppResult<String> {
    create_instance_at(store, package_id, "desktop")
}

pub fn create_instance_at(store: &Store, package_id: &str, location: &str) -> AppResult<String> {
    if !["desktop", "panel"].contains(&location) {
        return Err("INVALID_ARGUMENT: 未知展示位置".into());
    }
    let mut db = store.db.lock().map_err(err)?;
    let tx = db.transaction().map_err(err)?;
    let manifest: String = tx
        .query_row(
            "SELECT manifest FROM widget_packages WHERE id=?1",
            [package_id],
            |r| r.get(0),
        )
        .map_err(err)?;
    let manifest: Manifest = serde_json::from_str(&manifest).map_err(err)?;
    let settings = default_settings(&manifest.settings_schema);
    validate_settings(&manifest.settings_schema, &settings)?;
    let id = Uuid::new_v4().to_string();
    tx.execute(
        "INSERT INTO widget_instances(id,package_id,settings,position,location) VALUES(?1,?2,?3,(SELECT COALESCE(MAX(position),-1)+1 FROM widget_instances),?4)",
        params![id, package_id, settings.to_string(), location],
    )
    .map_err(err)?;
    if location == "panel" {
        let mut groups = crate::store::panel_groups(&tx)?;
        if let Some(group) = groups.active.clone() {
            groups.change(crate::panel::GroupChange::Move {
                instance: id.clone(),
                group: Some(group),
            })?;
            crate::store::save_panel_groups(&tx, &groups)?;
        }
    }
    tx.commit().map_err(err)?;
    Ok(id)
}

pub fn set_instance_size(store: &Store, instance: &str, width: u32, height: u32) -> AppResult<()> {
    let db = store.db.lock().map_err(err)?;
    let manifest:String=db.query_row("SELECT p.manifest FROM widget_instances i JOIN widget_packages p ON p.id=i.package_id WHERE i.id=?1",[instance],|r|r.get(0)).map_err(err)?;
    let m: Manifest = serde_json::from_str(&manifest).map_err(err)?;
    if width < m.min_size.width || height < m.min_size.height || width > 1600 || height > 1200 {
        return Err("INVALID_ARGUMENT: 实例尺寸不符合组件范围".into());
    }
    db.execute(
        "UPDATE widget_instances SET width=?1,height=?2 WHERE id=?3",
        params![width, height, instance],
    )
    .map_err(err)?;
    Ok(())
}

pub fn reorder_instances(store: &Store, ids: &[String]) -> AppResult<()> {
    let mut db = store.db.lock().map_err(err)?;
    let tx = db.transaction().map_err(err)?;
    let all = {
        let mut query = tx.prepare("SELECT id FROM widget_instances").map_err(err)?;
        let rows = query
            .query_map([], |r| r.get::<_, String>(0))
            .map_err(err)?;
        rows.collect::<Result<HashSet<_>, _>>().map_err(err)?
    };
    if ids.len() != all.len()
        || ids.iter().collect::<HashSet<_>>().len() != ids.len()
        || ids.iter().any(|id| !all.contains(id))
    {
        return Err("CONFLICT: 实例列表已变化，请刷新后排序".into());
    }
    for (position, id) in ids.iter().enumerate() {
        tx.execute(
            "UPDATE widget_instances SET position=?1 WHERE id=?2",
            params![position, id],
        )
        .map_err(err)?;
    }
    tx.commit().map_err(err)
}

pub fn remove_instance(store: &Store, sessions: &Sessions, instance: &str) -> AppResult<()> {
    remove_instance_before(store, sessions, instance, || Ok(()))
}
pub(crate) fn remove_instance_before(
    store: &Store,
    sessions: &Sessions,
    instance: &str,
    before: impl FnOnce() -> AppResult<()>,
) -> AppResult<()> {
    let _native = store.native_actions.lock().map_err(err)?;
    let mut sessions = sessions.0.lock().map_err(err)?;
    let mut db = store.db.lock().map_err(err)?;
    let transaction = db.transaction().map_err(err)?;
    before()?;
    if transaction
        .execute("DELETE FROM widget_instances WHERE id=?1", [instance])
        .map_err(err)?
        != 1
    {
        return Err("INVALID_ARGUMENT: 实例不存在".into());
    }
    crate::component_lifecycle::remove_persisted(&transaction, instance)?;
    transaction.commit().map_err(err)?;
    sessions.retain(|_, s| s.instance != instance);
    Ok(())
}

pub fn unregister_package(store: &Store, package: &str) -> AppResult<()> {
    // 核对引用与取消登记持有同一数据库锁，历史版本资源继续保留。
    let db = store.db.lock().map_err(err)?;
    let count: u64 = db
        .query_row(
            "SELECT count(*) FROM widget_instances WHERE package_id=?1",
            [package],
            |row| row.get(0),
        )
        .map_err(err)?;
    if count != 0 {
        return Err(format!("仍有 {count} 个实例使用此组件，请先管理实例"));
    }
    if db
        .execute("DELETE FROM widget_packages WHERE id=?1", [package])
        .map_err(err)?
        != 1
    {
        return Err("INVALID_ARGUMENT: 组件不存在".into());
    }
    Ok(())
}

#[derive(Clone)]
pub struct Session {
    pub instance: String,
    pub window: String,
    pub package_digest: Option<String>,
    pub preview: Option<Arc<Mutex<Preview>>>,
    pub shared_cursor: Option<(String, u64)>,
}
pub struct Preview {
    pub package: StagedPackage,
    pub settings: Value,
    pub storage: Value,
    pub ready_since: Option<Instant>,
    pub failure: Option<String>,
}
#[derive(Default)]
pub struct Sessions(pub Mutex<HashMap<String, Session>>);

pub fn set_floating(
    store: &Store,
    sessions: &Sessions,
    instance: &str,
    floating: bool,
) -> AppResult<bool> {
    let mut sessions = sessions.0.lock().map_err(err)?;
    let db = store.db.lock().map_err(err)?;
    let previous: bool = db
        .query_row(
            "SELECT floating FROM widget_instances WHERE id=?1",
            [instance],
            |r| r.get(0),
        )
        .map_err(err)?;
    db.execute(
        "UPDATE widget_instances SET floating=?1 WHERE id=?2",
        params![floating, instance],
    )
    .map_err(err)?;
    sessions.retain(|_, s| s.instance != instance);
    Ok(previous)
}

#[cfg(test)]
pub fn open_session(
    store: &Store,
    sessions: &Sessions,
    window: &str,
    instance: &str,
) -> AppResult<Value> {
    open_session_expected(store, sessions, window, instance, None)
}
pub fn open_session_expected(
    store: &Store,
    sessions: &Sessions,
    window: &str,
    instance: &str,
    expected_digest: Option<&str>,
) -> AppResult<Value> {
    open_session_inner(store, sessions, window, instance, expected_digest, false)
}

/// 正式宿主角色直接校验数据库归属；main 管理窗口没有展示权限。
pub fn open_display_session(
    store: &Store,
    sessions: &Sessions,
    window: &str,
    instance: &str,
    expected_digest: Option<&str>,
) -> AppResult<Value> {
    open_session_inner(store, sessions, window, instance, expected_digest, true)
}
fn open_session_inner(
    store: &Store,
    sessions: &Sessions,
    window: &str,
    instance: &str,
    expected_digest: Option<&str>,
    display: bool,
) -> AppResult<Value> {
    let mut sessions = sessions.0.lock().map_err(err)?;
    let db = store.db.lock().map_err(err)?;
    let (package, settings, floating): (String, String, bool) = db
        .query_row(
            "SELECT package_id,settings,floating FROM widget_instances WHERE id=?1",
            [instance],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )
        .map_err(err)?;
    let detail = window == format!("detail-{instance}");
    // 只有宿主能以这个窗口标签打开已安装的行情详情，通知点击时可独立于面板显隐。
    let market_detail = detail && package == crate::alert_notice::MARKET_PACKAGE;
    let keyboard = window == format!("keyboard-{instance}");
    let reminder = crate::reminder_host::surface_role(window, instance);
    let clipboard = crate::clipboard_surface::role(window, instance);
    let clipboard_tool = crate::clipboard_tools::role(window, instance);
    let assistant = crate::assistant_host::shell_role(window, instance);
    let job = crate::job_surfaces::shell_role(window, instance);
    let pomodoro_window = crate::pomodoro_window::role(window, instance);
    if display {
        let (location, visible): (String, bool) = db
            .query_row(
                "SELECT location,visible FROM widget_instances WHERE id=?1",
                [instance],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .map_err(err)?;
        let hidden = db
            .query_row(
                "SELECT value FROM app_settings WHERE key='hidden_all'",
                [],
                |r| r.get::<_, String>(0),
            )
            .unwrap_or_default()
            == "true";
        if hidden && !market_detail
            || !(keyboard
                || reminder.is_some()
                || clipboard.is_some()
                || clipboard_tool.is_some()
                || assistant
                || job
                || market_detail)
                && !visible
            || !(detail
                || keyboard
                || reminder.is_some()
                || clipboard.is_some()
                || clipboard_tool.is_some()
                || assistant
                || job
                || pomodoro_window
                || window == "panel"
                    && location == "panel"
                    && crate::store::panel_groups(&db)?.contains(instance)
                || window == format!("float-{instance}") && location == "desktop")
        {
            return Err("SESSION_EXPIRED: 当前窗口不是可见实例的展示所有者".into());
        }
    } else if !(window == "main" && !floating || window == format!("float-{instance}") && floating)
    {
        return Err("SESSION_EXPIRED: 实例已移动".into());
    }
    let manifest: String = db
        .query_row(
            "SELECT manifest FROM widget_packages WHERE id=?1",
            [&package],
            |r| r.get(0),
        )
        .map_err(err)?;
    let manifest: Manifest = serde_json::from_str(&manifest).map_err(err)?;
    if pomodoro_window
        && (package != crate::pomodoro_window::PACKAGE
            || !manifest
                .capabilities
                .iter()
                .any(|c| c == crate::pomodoro_window::CAPABILITY)
            || !crate::pomodoro_window::load(&db, instance)?.config.enabled)
    {
        return Err("CAPABILITY_DENIED: 当前实例未启用番茄专用窗".into());
    }
    if job
        && (package != crate::job_protocol::PACKAGE
            || !manifest
                .capabilities
                .iter()
                .any(|c| c == crate::job_protocol::CAPABILITY))
    {
        return Err("CAPABILITY_DENIED: AI直聘壳与固定组件或能力不符".into());
    }
    if assistant
        && (package != crate::assistant_host::PACKAGE
            || !manifest
                .capabilities
                .iter()
                .any(|c| c == crate::assistant_host::CAPABILITY))
    {
        return Err("CAPABILITY_DENIED: 助手本机壳与固定组件或能力不符".into());
    }
    if clipboard_tool.is_some()
        && (package != crate::clipboard_host::SEARCH
            || !crate::clipboard_host::grants(&manifest.capabilities, crate::clipboard_host::TOOLS)
            || !manifest.capabilities.iter().any(|c| c == "ai.generate"))
    {
        return Err("CAPABILITY_DENIED: 固定剪切板工具类型或能力不符".into());
    }
    if let Some(kind) = clipboard {
        let expected = if kind == crate::clipboard_surface::Kind::History {
            crate::clipboard_host::HISTORY
        } else {
            crate::clipboard_host::SEARCH
        };
        if package != expected
            || !crate::clipboard_host::grants(
                &manifest.capabilities,
                crate::clipboard_host::CONTROL,
            )
        {
            return Err("CAPABILITY_DENIED: 专用窗口与剪切板类型或能力不符".into());
        }
    }
    if reminder.is_some()
        && !crate::reminder_host::surface_allowed(&db, window, instance, &manifest)?
    {
        return Err("CAPABILITY_DENIED: 当前实例未启用对应的专用提醒显示".into());
    }
    if keyboard
        && (package != crate::keyboard_host::PACKAGE
            || !manifest
                .capabilities
                .iter()
                .any(|cap| cap == "keyboard.display")
            || !crate::keyboard_host::enabled(&db, instance)?)
    {
        return Err("CAPABILITY_DENIED: 当前实例未启用键盘演示".into());
    }
    let digest: String = db
        .query_row(
            "SELECT digest FROM widget_packages WHERE id=?1",
            [&package],
            |r| r.get(0),
        )
        .map_err(err)?;
    if expected_digest.is_some_and(|expected| expected != digest) {
        return Err("VERSION_INCOMPATIBLE: 组件版本已更新，请重新加载".into());
    }
    if display && detail {
        let allowed = manifest.capabilities.iter().any(|capability| {
            if package == crate::cloud_workbench::COMPONENT_ID {
                capability == crate::cloud_workbench::CAPABILITY
            } else if package == crate::binance_account::PACKAGE {
                capability == crate::binance_account::READ
            } else {
                capability == "alerts.manage" || capability == "focus.pomodoro"
            }
        });
        if !allowed {
            return Err("CAPABILITY_DENIED: 此组件未声明详情能力".into());
        }
    }
    let token = Uuid::new_v4().to_string();
    sessions.retain(|_, s| {
        s.instance != instance
            || display
                && (display_role(&s.window) != display_role(window)
                    || s.window != window
                        && display_role(window) == "job-knowledge"
                        && display_role(&s.window) == "job-knowledge")
    });
    sessions.insert(
        token.clone(),
        Session {
            instance: instance.into(),
            window: window.into(),
            package_digest: Some(digest.clone()),
            preview: None,
            shared_cursor: None,
        },
    );
    Ok(
        json!({"token":token,"instanceId":instance,"packageId":package,"digest":digest,"entry":manifest.entry,"resourcePath":format!("{package}/{digest}/{}",manifest.entry),"version":manifest.version,"capabilities":manifest.capabilities,"role":display_role(window),"settings":serde_json::from_str::<Value>(&settings).map_err(err)?}),
    )
}

fn display_role(window: &str) -> &'static str {
    if window.starts_with("pomodoro-window-") {
        return "pomodoro-window";
    }
    if let Some(role) = crate::job_surfaces::role(window) {
        return role;
    }
    if window.starts_with("assistant-shell-") {
        return "assistant-shell";
    }
    for (prefix, role) in [
        ("clipboard-tool-settings-", "clipboard-settings"),
        ("clipboard-tool-mindmap-", "clipboard-mindmap"),
        ("clipboard-tool-translate-", "clipboard-translate"),
    ] {
        if window.starts_with(prefix) {
            return role;
        }
    }
    if window.starts_with("clipboard-") {
        return "clipboard-popup";
    }
    if window.starts_with("break-") {
        return "break-overlay";
    }
    if window.starts_with("keyboard-") {
        "keyboard-overlay"
    } else if window.starts_with("detail-") {
        "details"
    } else {
        "primary"
    }
}
pub fn open_preview(
    sessions: &Sessions,
    window: &str,
    instance: &str,
    preview: Arc<Mutex<Preview>>,
) -> AppResult<Value> {
    if window != instance {
        return Err("CAPABILITY_DENIED: 试加载只能使用对应隐藏容器".into());
    }
    let mut sessions = sessions.0.lock().map_err(err)?;
    let value = preview.lock().map_err(err)?;
    let token = Uuid::new_v4().to_string();
    let m = &value.package.manifest;
    let result = json!({"token":token,"instanceId":instance,"packageId":m.id,"entry":m.entry,"digest":value.package.digest,"resourcePath":format!("{}/{}/{}",m.id,value.package.digest,m.entry),"version":m.version,"capabilities":m.capabilities,"preview":true});
    drop(value);
    sessions.retain(|_, s| s.instance != instance);
    sessions.insert(
        token,
        Session {
            instance: instance.into(),
            window: window.into(),
            package_digest: None,
            preview: Some(preview),
            shared_cursor: None,
        },
    );
    Ok(result)
}

/// 有副作用的原生能力统一核对窗口、当前会话和清单声明，试加载不授予权限。
pub fn require_capability(
    store: &Store,
    sessions: &Sessions,
    window: &str,
    token: &str,
    capability: &str,
) -> AppResult<String> {
    with_capability(store, sessions, window, token, capability, |session| {
        Ok(session.instance.clone())
    })
}
/// 整个原生请求保留会话锁，防止解析数据源后会话切换仍写入旧/新源。
pub(crate) fn with_capability<T>(
    store: &Store,
    sessions: &Sessions,
    window: &str,
    token: &str,
    capability: &str,
    action: impl FnOnce(&mut Session) -> AppResult<T>,
) -> AppResult<T> {
    with_any_capability(store, sessions, window, token, &[capability], action)
}

pub(crate) fn with_any_capability<T>(
    store: &Store,
    sessions: &Sessions,
    window: &str,
    token: &str,
    capabilities: &[&str],
    action: impl FnOnce(&mut Session) -> AppResult<T>,
) -> AppResult<T> {
    if window.starts_with("keyboard-") {
        return Err("CAPABILITY_DENIED: 键盘叠加层只读".into());
    }
    let mut sessions = sessions.0.lock().map_err(err)?;
    let session = sessions
        .get_mut(token)
        .filter(|s| s.window == window)
        .ok_or("SESSION_EXPIRED: 请重新加载组件")?;
    if session.preview.is_some() {
        return Err("CAPABILITY_DENIED: 试加载不启用原生能力".into());
    }
    let definition: String = store.db.lock().map_err(err)?.query_row("SELECT p.manifest FROM widget_instances i JOIN widget_packages p ON p.id=i.package_id WHERE i.id=?1", [&session.instance], |row| row.get(0)).map_err(err)?;
    let manifest: Manifest = serde_json::from_str(&definition).map_err(err)?;
    if !manifest
        .capabilities
        .iter()
        .any(|c| capabilities.contains(&c.as_str()))
    {
        return Err(format!(
            "CAPABILITY_DENIED: 未声明{}",
            capabilities.join("或")
        ));
    }
    action(session)
}

fn storage_limit(manifest: &Manifest) -> usize {
    if manifest
        .capabilities
        .iter()
        .any(|c| c == "storage.document")
    {
        32 * 1024 * 1024
    } else {
        4 * 1024 * 1024
    }
}

pub fn gateway(
    store: &Store,
    sessions: &Sessions,
    window: &str,
    token: &str,
    method: &str,
    args: Value,
) -> AppResult<Value> {
    crate::keyboard_host::overlay_method(window, method)?;
    crate::reminder_host::surface_method(window, method)?;
    crate::clipboard_surface::surface_method(window, method)?;
    crate::pomodoro_window_native::surface_method(window, method)?;
    let _native = if method.starts_with("library.") {
        Some(store.native_actions.lock().map_err(err)?)
    } else {
        None
    };
    let mut sessions = sessions.0.lock().map_err(err)?;
    if matches!(method, "library.bind" | "library.create") {
        let current = sessions
            .get(token)
            .filter(|session| session.window == window && session.preview.is_none())
            .map(|session| session.instance.clone());
        if let Some(instance) = current {
            if sessions.values().any(|other| {
                other.instance == instance && other.window != window && other.preview.is_none()
                    // 专用钟面没有可丢失的编辑草稿；切源事务仍使其旧会话失效。
                    && !crate::pomodoro_window::role(&other.window,&instance)
            }) {
                return Err(
                    "CONFLICT: 请先保存并关闭该实例的其他详情窗口，再从主组件切换数据源".into(),
                );
            }
        }
    }
    let session = sessions
        .get_mut(token)
        .filter(|s| s.window == window)
        .ok_or("SESSION_EXPIRED: 请重新加载组件")?;
    if let Some(preview) = &session.preview {
        let mut preview = preview.lock().map_err(err)?;
        if preview.failure.is_some() {
            return Err("DATA_UNAVAILABLE: 试加载已失败".into());
        }
        if method != "runtime.ready"
            && !preview
                .package
                .manifest
                .capabilities
                .iter()
                .any(|c| c == "storage.instance")
        {
            return Err("CAPABILITY_DENIED: 未声明实例存储".into());
        }
        let result = match method {
            "runtime.ready" => Ok(Value::Null),
            "settings.get" => Ok(preview.settings.clone()),
            "settings.update" => {
                validate_settings(&preview.package.manifest.settings_schema, &args)?;
                preview.settings = args.clone();
                Ok(args)
            }
            "storage.get" => Ok(preview.storage.clone()),
            "storage.set"
                if args.is_object()
                    && args.to_string().len() <= storage_limit(&preview.package.manifest) =>
            {
                preview.storage = args.clone();
                Ok(args)
            }
            _ => Err("CAPABILITY_DENIED: 试加载仅允许隔离的实例配置及存储".into()),
        };
        if result.is_ok()
            && preview.ready_since.is_none()
            && (method == "runtime.ready" || preview.package.manifest.load_check.is_none())
        {
            preview.ready_since = Some(Instant::now());
        }
        return result;
    }
    let mut db = store.db.lock().map_err(err)?;
    // 共享库状态/目录轮询不能为每次请求加载最多32 MiB的私有文档。
    let sql = if method.starts_with("library.") && method != "library.create" {
        "SELECT p.manifest,i.settings,'{}' FROM widget_instances i JOIN widget_packages p ON p.id=i.package_id WHERE i.id=?1"
    } else if method == "library.create" {
        "SELECT p.manifest,i.settings,CASE WHEN p.id IN('local.souldesk.widgetjs.todo','local.souldesk.widgetjs.calendar-large','local.souldesk.widgetjs.pomodoro') THEN '{}' ELSE i.storage END FROM widget_instances i JOIN widget_packages p ON p.id=i.package_id WHERE i.id=?1"
    } else {
        "SELECT p.manifest,i.settings,i.storage FROM widget_instances i JOIN widget_packages p ON p.id=i.package_id WHERE i.id=?1"
    };
    let (manifest, settings, storage): (String, String, String) = db
        .query_row(sql, [&session.instance], |r| {
            Ok((r.get(0)?, r.get(1)?, r.get(2)?))
        })
        .map_err(err)?;
    let m: Manifest = serde_json::from_str(&manifest).map_err(err)?;
    if method == "runtime.ready" {
        return Ok(Value::Null);
    }
    if !m.capabilities.iter().any(|c| c == "storage.instance") {
        return Err("CAPABILITY_DENIED: 未声明实例存储".into());
    }
    if method.starts_with("library.") {
        let (result, invalidate) =
            crate::shared_library::command(&mut db, session, &m, method, args, &storage)?;
        if invalidate {
            let instance = session.instance.clone();
            sessions.retain(|_, current| current.instance != instance);
        }
        return Ok(result);
    }
    match method {
        "settings.get" => serde_json::from_str(&settings).map_err(err),
        "settings.update" => {
            validate_settings(&m.settings_schema, &args)?;
            db.execute(
                "UPDATE widget_instances SET settings=?1 WHERE id=?2",
                params![args.to_string(), session.instance],
            )
            .map_err(err)?;
            Ok(args)
        }
        "storage.get" => {
            if let Some(value) = crate::shared_library::storage_get(&db, session, &m, &storage)? {
                return Ok(value);
            }
            serde_json::from_str(&storage).map_err(err)
        }
        "storage.set" => {
            if !args.is_object() || args.to_string().len() > storage_limit(&m) {
                return Err(format!(
                    "INVALID_ARGUMENT: 存储需要 {} MiB 内对象",
                    storage_limit(&m) / 1024 / 1024
                ));
            }
            if crate::shared_library::storage_set(&mut db, session, &m, &args)? {
                return Ok(args);
            }
            db.execute(
                "UPDATE widget_instances SET storage=?1 WHERE id=?2",
                params![args.to_string(), session.instance],
            )
            .map_err(err)?;
            Ok(args)
        }
        _ => Err("CAPABILITY_DENIED: 未知或未开放的方法".into()),
    }
}

pub const COMPONENT_CSP: &str = "default-src 'none'; script-src 'self'; style-src 'self'; img-src 'self' data:; font-src 'self' data:; media-src 'self'; connect-src 'none'; frame-src 'none'; object-src 'none'; base-uri 'none'; form-action 'none'";

pub fn resource_csp(store: &Store, path: &str) -> String {
    (|| {
        let path = percent_encoding::percent_decode_str(path.trim_start_matches('/'))
            .decode_utf8()
            .map_err(err)?;
        let (package, digest, _) = resource_parts(&path)?;
        let (_, manifest) = resource_version(store, package, digest)?;
        Ok::<_, String>(manifest_resource_csp(&manifest))
    })()
    .unwrap_or_else(|_| COMPONENT_CSP.to_owned())
}

fn manifest_resource_csp(manifest: &str) -> String {
    let Ok(manifest) = serde_json::from_str::<Manifest>(manifest) else {
        return COMPONENT_CSP.to_owned();
    };
    let capabilities = manifest.capabilities;
    let mut policy = COMPONENT_CSP.to_owned();
    if capabilities
        .iter()
        .any(|value| value == "ai.generate" || value == crate::job_protocol::CAPABILITY)
    {
        // 固定图形引擎生成SVG样式；样式许可不开放脚本求值、HTTP或工作线程。
        policy = policy.replace("style-src 'self'", "style-src 'self' 'unsafe-inline'");
    }
    if capabilities.iter().any(|value| value == "web.embed") {
        policy = policy.replace("frame-src 'none'", "frame-src https:");
    }
    if capabilities.iter().any(|value| {
        value == crate::component_registry::LEGACY_CONTENT_READ
            || value == crate::component_registry::HTTPS_IMAGES
    }) {
        policy = policy.replace("img-src 'self' data:", "img-src 'self' data: https:");
    }
    if capabilities
        .iter()
        .any(|value| value == crate::job_protocol::CAPABILITY)
    {
        // 固定AI直聘包显示BOSS职位资料中的公司图片，不因此开放HTTP或嵌入网页。
        policy = policy.replace("img-src 'self' data:", "img-src 'self' data: https:");
    }
    crate::asset_permissions::apply(policy, &capabilities)
}

pub fn resource(store: &Store, path: &str) -> AppResult<(Vec<u8>, String)> {
    let (bytes, mime, _) = resource_with_policy(store, path)?;
    Ok((bytes, mime))
}

fn resource_parts(path: &str) -> AppResult<(&str, Option<&str>, &str)> {
    if !safe_path(path) {
        return Err("无效资源路径".into());
    }
    let (id, remaining) = path.split_once('/').ok_or("缺少组件标识")?;
    let (digest, relative) = if remaining.starts_with("dist/") {
        (None, remaining)
    } else {
        let (digest, relative) = remaining.split_once('/').ok_or("缺少组件版本")?;
        if digest.len() != 64 || !digest.bytes().all(|c| c.is_ascii_hexdigit()) {
            return Err("组件版本无效".into());
        }
        (Some(digest), relative)
    };
    Ok((id, digest, relative))
}

fn resource_version(
    store: &Store,
    package: &str,
    digest: Option<&str>,
) -> AppResult<(String, String)> {
    let db = store.db.lock().map_err(err)?;
    if let Some(digest) = digest {
        db.query_row(
            "SELECT directory, manifest FROM widget_versions WHERE package_id=?1 AND digest=?2",
            params![package, digest],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
    } else {
        db.query_row(
            "SELECT directory, manifest FROM widget_packages WHERE id=?1",
            [package],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
    }
    .map_err(err)
}

pub(crate) fn resource_with_policy(
    store: &Store,
    path: &str,
) -> AppResult<(Vec<u8>, String, String)> {
    let path = percent_encoding::percent_decode_str(path.trim_start_matches('/'))
        .decode_utf8()
        .map_err(err)?;
    let (id, digest, relative) = resource_parts(&path)?;
    if !relative.starts_with("dist/") || !static_resource(relative) {
        return Err("只允许页面资源".into());
    }
    // 文件目录和权限清单来自同一条版本记录，升级时也不会错配。
    let (directory, manifest) = resource_version(store, id, digest)?;
    let policy = manifest_resource_csp(&manifest);
    if relative == "dist/__souldesk_runtime.js" {
        return Ok((
            include_bytes!("../../sdk/runtime.js").to_vec(),
            "text/javascript".into(),
            policy,
        ));
    }
    let root = PathBuf::from(directory).canonicalize().map_err(err)?;
    let file = root.join(relative).canonicalize().map_err(err)?;
    if !file.starts_with(&root)
        || !file.is_file()
        || std::fs::metadata(&file).map_err(err)?.len() > 20 * 1024 * 1024
    {
        return Err("资源不可访问".into());
    }
    let mut bytes = std::fs::read(&file).map_err(err)?;
    if relative.ends_with(".html") {
        let prefix = if let Some(digest) = digest {
            format!("/{id}/{digest}")
        } else {
            format!("/{id}")
        };
        bytes = monitor_html(bytes, &format!("{prefix}/dist/__souldesk_runtime.js"))?;
    }
    Ok((
        bytes,
        mime_guess::from_path(file)
            .first_or_octet_stream()
            .to_string(),
        policy,
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    // 直接使用广场 ZIP 检查存储契约。此处不启动网页，隐藏试加载另由 verify-widgetjs 验收。
    #[test]
    #[ignore = "需要 SOULDESK_INTEGRATION_PACKAGES 指向本轮广场 ZIP 目录"]
    fn external_zips_reimport_preserves_instances_after_reopen() {
        let packages = crate::presets::catalog().expect("需要包含组件 ZIP 的有效绝对目录");
        let package_count = packages.len();
        let root = std::env::temp_dir().join(format!("souldesk-external-{}", Uuid::new_v4()));
        let store = Store::open(root.clone()).unwrap();
        let sessions = Sessions::default();
        let mut expected = Vec::new();
        for (_, path) in packages {
            let package = import(&store, &path).unwrap();
            let writable = package
                .capabilities
                .iter()
                .any(|cap| cap == "storage.instance");
            for location in ["desktop", "panel"] {
                let id = create_instance_at(&store, &package.id, location).unwrap();
                let session = open_session(&store, &sessions, "main", &id).unwrap();
                let payload = json!({"probe": id});
                let saved = gateway(
                    &store,
                    &sessions,
                    "main",
                    session["token"].as_str().unwrap(),
                    "storage.set",
                    payload.clone(),
                );
                assert_eq!(saved.is_ok(), writable);
                expected.push((
                    id,
                    package.id.clone(),
                    location,
                    writable.then_some(payload),
                ));
            }
            import(&store, &path).unwrap();
            println!("{} {}", package.id, package.version);
        }
        drop(sessions);
        drop(store);
        let store = Store::open(root).unwrap();
        let sessions = Sessions::default();
        let snapshot = store.snapshot().unwrap();
        let instances = snapshot["instances"].as_array().unwrap();
        assert_eq!(instances.len(), package_count * 2);
        for (id, package, location, payload) in expected {
            let item = instances.iter().find(|item| item["id"] == id).unwrap();
            assert_eq!(item["packageId"], package);
            assert_eq!(item["location"], location);
            let session = open_session(&store, &sessions, "main", &id).unwrap();
            let saved = gateway(
                &store,
                &sessions,
                "main",
                session["token"].as_str().unwrap(),
                "storage.get",
                Value::Null,
            );
            assert_eq!(saved.ok(), payload);
        }
        println!(
            "验收通过，{package_count} 个外部 ZIP，重开后 {} 个实例",
            instances.len()
        );
    }

    #[test]
    fn panel_addition_joins_current_group_and_preserves_existing_instances_after_restart() {
        let root = std::env::temp_dir().join(format!("souldesk-panel-add-{}", Uuid::new_v4()));
        let store = Store::open(root.clone()).unwrap();
        let manifest: Value =
            serde_json::from_str(include_str!("../../tests/fixtures/surface/manifest.json"))
                .unwrap();
        import(&store, &fixture(&root, &manifest, None)).unwrap();
        let desktop = create_instance(&store, "local.fixture.surface").unwrap();
        let ungrouped = create_instance_at(&store, "local.fixture.surface", "panel").unwrap();
        let groups = store
            .change_panel_groups(
                crate::panel::GroupChange::Create {
                    name: "工作".into(),
                },
                None,
            )
            .unwrap();
        let added = create_instance_at(&store, "local.fixture.surface", "panel").unwrap();
        assert_eq!(store.panel_groups().unwrap().active, groups.active);
        assert_eq!(
            store.panel_groups().unwrap().membership[&added],
            groups.active.unwrap()
        );
        assert!(!store
            .panel_groups()
            .unwrap()
            .membership
            .contains_key(&ungrouped));
        let snapshot = store.snapshot().unwrap();
        let instances = snapshot["instances"].as_array().unwrap();
        assert_eq!(instances[0]["id"], desktop);
        assert_eq!(instances[0]["location"], "desktop");
        for (instance, id) in instances[1..].iter().zip([&ungrouped, &added]) {
            assert_eq!(instance["id"], *id);
            assert_eq!(instance["location"], "panel");
            assert_eq!(instance["visible"], true);
            assert_eq!(instance["pinned"], false);
            assert_eq!(instance["settings"], instances[0]["settings"]);
        }
        drop(store);
        let restored = Store::open(root).unwrap();
        assert_eq!(
            restored.snapshot().unwrap()["instances"],
            snapshot["instances"]
        );
        assert!(restored.panel_groups().unwrap().contains(&added));
    }

    #[test]
    fn panel_addition_rolls_back_instance_when_group_save_fails() {
        let root =
            std::env::temp_dir().join(format!("souldesk-panel-add-failure-{}", Uuid::new_v4()));
        let store = Store::open(root.clone()).unwrap();
        let manifest: Value =
            serde_json::from_str(include_str!("../../tests/fixtures/surface/manifest.json"))
                .unwrap();
        import(&store, &fixture(&root, &manifest, None)).unwrap();
        store
            .change_panel_groups(
                crate::panel::GroupChange::Create {
                    name: "工作".into(),
                },
                None,
            )
            .unwrap();
        let before = store.snapshot().unwrap();
        store.db.lock().unwrap().execute_batch("CREATE TEMP TRIGGER refuse_panel_add BEFORE INSERT ON app_settings WHEN NEW.key='panel_groups' BEGIN SELECT RAISE(ABORT,'测试分组保存失败'); END;").unwrap();
        assert!(create_instance_at(&store, "local.fixture.surface", "panel").is_err());
        let after = store.snapshot().unwrap();
        assert_eq!(after["instances"], before["instances"]);
        assert_eq!(after["panelGroups"], before["panelGroups"]);
    }

    #[test]
    fn ai_job_capability_stages_as_a_standard_package_only_for_its_fixed_identity() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR"))
            .parent()
            .unwrap()
            .join("artifacts")
            .join(format!(
                "desktop-integration-widgetjs-ai-job-package-{}",
                Uuid::new_v4()
            ));
        let store = Store::open(root.clone()).unwrap();
        let mut manifest: Value =
            serde_json::from_str(include_str!("../../tests/fixtures/surface/manifest.json"))
                .unwrap();
        manifest["id"] = json!(crate::job_protocol::PACKAGE);
        manifest["capabilities"] = json!([crate::job_protocol::CAPABILITY]);
        let staged = stage(&store, &fixture(&root, &manifest, None)).unwrap();
        let sessions = Sessions::default();
        activate_sessions(&store, &sessions, &staged).unwrap();
        let instance = create_instance(&store, crate::job_protocol::PACKAGE).unwrap();
        let label = format!("job-shell-{instance}-{}", Uuid::new_v4());
        let value = open_display_session(&store, &sessions, &label, &instance, None).unwrap();
        assert_eq!(value["role"], "job-search");
        assert_eq!(value["packageId"], crate::job_protocol::PACKAGE);
        let policy = resource_csp(
            &store,
            &format!("{}/dist/index.html", crate::job_protocol::PACKAGE),
        );
        assert!(policy.contains("style-src 'self' 'unsafe-inline'"));
        assert!(policy.contains("img-src 'self' data: https:"));
        assert!(policy.contains("connect-src 'none'") && policy.contains("frame-src 'none'"));
        assert!(!policy.contains("unsafe-eval") && !policy.contains("worker-src"));
        manifest["id"] = json!("local.example.other-job");
        assert!(stage(&store, &fixture(&root, &manifest, None)).is_err());
    }

    #[test]
    fn instance_storage_accepts_documents_up_to_four_mib_and_rejects_larger_without_data_loss() {
        let root = std::env::temp_dir().join(format!("souldesk-document-{}", Uuid::new_v4()));
        let store = Store::open(root.clone()).unwrap();
        let manifest: Value =
            serde_json::from_str(include_str!("../../tests/fixtures/surface/manifest.json"))
                .unwrap();
        import(&store, &fixture(&root, &manifest, None)).unwrap();
        let id = create_instance(&store, "local.fixture.surface").unwrap();
        let other = create_instance(&store, "local.fixture.surface").unwrap();
        let sessions = Sessions::default();
        let session = open_session(&store, &sessions, "main", &id).unwrap();
        let token = session["token"].as_str().unwrap();
        let document = json!({"text":"中".repeat(100_000)});
        assert_eq!(
            gateway(
                &store,
                &sessions,
                "main",
                token,
                "storage.set",
                document.clone()
            )
            .unwrap(),
            document
        );
        let oversized = json!({"text":"中".repeat(1_400_000)});
        assert!(
            gateway(&store, &sessions, "main", token, "storage.set", oversized)
                .unwrap_err()
                .contains("4 MiB")
        );
        assert_eq!(
            gateway(&store, &sessions, "main", token, "storage.get", Value::Null).unwrap(),
            document
        );
        let other_session = open_session(&store, &sessions, "main", &other).unwrap();
        assert_eq!(
            gateway(
                &store,
                &sessions,
                "main",
                other_session["token"].as_str().unwrap(),
                "storage.get",
                Value::Null
            )
            .unwrap(),
            json!({})
        );
        let preview = Arc::new(Mutex::new(Preview {
            settings: initial_settings(&serde_json::from_value(manifest.clone()).unwrap()),
            package: stage(&store, &fixture(&root, &manifest, None)).unwrap(),
            storage: json!({}),
            ready_since: None,
            failure: None,
        }));
        let trial = open_preview(
            &sessions,
            "trial-document",
            "trial-document",
            preview.clone(),
        )
        .unwrap();
        assert_eq!(
            gateway(
                &store,
                &sessions,
                "trial-document",
                trial["token"].as_str().unwrap(),
                "storage.set",
                document.clone()
            )
            .unwrap(),
            document
        );
        assert!(gateway(
            &store,
            &sessions,
            "trial-document",
            trial["token"].as_str().unwrap(),
            "storage.set",
            json!({"text":"a".repeat(4 * 1024 * 1024)})
        )
        .is_err());
        assert_eq!(preview.lock().unwrap().storage, document);
    }

    #[test]
    fn declared_document_storage_allows_large_scenes_and_keeps_ordinary_instances_at_four_mib() {
        let root = std::env::temp_dir().join(format!("souldesk-large-scene-{}", Uuid::new_v4()));
        let store = Store::open(root.clone()).unwrap();
        let mut manifest: Value =
            serde_json::from_str(include_str!("../../tests/fixtures/surface/manifest.json"))
                .unwrap();
        manifest["capabilities"] = json!(["storage.instance", "storage.document"]);
        import(&store, &fixture(&root, &manifest, None)).unwrap();
        let id = create_instance(&store, "local.fixture.surface").unwrap();
        let sessions = Sessions::default();
        let session = open_session(&store, &sessions, "main", &id).unwrap();
        let token = session["token"].as_str().unwrap();
        let scene = json!({"scene":"x".repeat(5 * 1024 * 1024)});
        gateway(
            &store,
            &sessions,
            "main",
            token,
            "storage.set",
            scene.clone(),
        )
        .unwrap();
        assert!(gateway(
            &store,
            &sessions,
            "main",
            token,
            "storage.set",
            json!({"scene":"x".repeat(32 * 1024 * 1024)})
        )
        .unwrap_err()
        .contains("32 MiB"));
        assert_eq!(
            gateway(&store, &sessions, "main", token, "storage.get", Value::Null).unwrap(),
            scene
        );
    }
    use std::io::Write;
    #[test]
    fn formal_primary_and_detail_sessions_are_isolated_and_manager_cannot_mount() {
        let root =
            std::env::temp_dir().join(format!("souldesk-display-session-{}", Uuid::new_v4()));
        let store = Store::open(root.clone()).unwrap();
        let sessions = Sessions::default();
        let mut manifest: Value =
            serde_json::from_str(include_str!("../../tests/fixtures/surface/manifest.json"))
                .unwrap();
        manifest["capabilities"] = json!(["storage.instance", "alerts.manage"]);
        import(&store, &fixture(&root, &manifest, None)).unwrap();
        let id = create_instance(&store, manifest["id"].as_str().unwrap()).unwrap();
        let label = format!("float-{id}");
        let detail = format!("detail-{id}");
        assert!(open_display_session(&store, &sessions, "main", &id, None).is_err());
        assert!(open_display_session(&store, &sessions, "panel", &id, None).is_err());
        let primary = open_display_session(&store, &sessions, &label, &id, None).unwrap();
        assert_eq!(primary["capabilities"], manifest["capabilities"]);
        let extra = open_display_session(&store, &sessions, &detail, &id, None).unwrap();
        assert_eq!(extra["role"], "details");
        assert_eq!(sessions.0.lock().unwrap().len(), 2);
        assert!(gateway(
            &store,
            &sessions,
            &label,
            primary["token"].as_str().unwrap(),
            "settings.get",
            Value::Null
        )
        .is_ok());
        assert!(gateway(
            &store,
            &sessions,
            &detail,
            primary["token"].as_str().unwrap(),
            "settings.get",
            Value::Null
        )
        .is_err());
        store.presentation(&id, "panel", true, false).unwrap();
        assert!(open_display_session(&store, &sessions, &label, &id, None).is_err());
        // 正式协调器在转移之前撤销旧会话；新握手只替换同角色，详情不挤掉主展示。
        let panel = open_display_session(&store, &sessions, "panel", &id, None).unwrap();
        assert!(gateway(
            &store,
            &sessions,
            &label,
            primary["token"].as_str().unwrap(),
            "settings.get",
            Value::Null
        )
        .is_err());
        assert!(gateway(
            &store,
            &sessions,
            "panel",
            panel["token"].as_str().unwrap(),
            "settings.get",
            Value::Null
        )
        .is_ok());
        store.save_preference("hidden_all", "true").unwrap();
        assert!(open_display_session(&store, &sessions, "panel", &id, None).is_err());
    }

    #[test]
    fn cloud_console_requires_the_fixed_component_and_its_read_capability() {
        let root = std::env::temp_dir().join(format!("souldesk-cloud-console-{}", Uuid::new_v4()));
        let store = Store::open(root.clone()).unwrap();
        let sessions = Sessions::default();
        let mut manifest: Value =
            serde_json::from_str(include_str!("../../tests/fixtures/surface/manifest.json"))
                .unwrap();
        let package = crate::cloud_workbench::COMPONENT_ID;
        manifest["id"] = json!(package);
        manifest["version"] = json!("0.1.2");
        manifest["capabilities"] = json!([
            crate::cloud_workbench::CAPABILITY,
            crate::cloud_workbench::WAKE
        ]);
        import(&store, &fixture(&root, &manifest, None)).unwrap();
        let id = create_instance(&store, package).unwrap();
        let primary = format!("float-{id}");
        let detail = format!("detail-{id}");
        let main = open_display_session(&store, &sessions, &primary, &id, None).unwrap();
        let first = open_display_session(&store, &sessions, &detail, &id, None).unwrap();
        let ready = open_display_session(&store, &sessions, &detail, &id, first["digest"].as_str())
            .unwrap();
        assert_eq!(ready["role"], "details");
        assert_eq!(ready["capabilities"], manifest["capabilities"]);
        assert!(sessions
            .0
            .lock()
            .unwrap()
            .contains_key(main["token"].as_str().unwrap()));

        manifest["id"] = json!("local.fixture.surface");
        assert!(import(&store, &fixture(&root, &manifest, None)).is_err());

        manifest["id"] = json!(package);
        manifest["version"] = json!("0.1.3");
        manifest["capabilities"] = json!([crate::cloud_workbench::WAKE]);
        import(&store, &fixture(&root, &manifest, None)).unwrap();
        let error = open_display_session(&store, &sessions, &detail, &id, None).unwrap_err();
        assert_eq!(error, "CAPABILITY_DENIED: 此组件未声明详情能力");
    }

    #[test]
    fn confirmed_update_requires_the_same_installed_digest() {
        let root =
            std::env::temp_dir().join(format!("souldesk-confirmed-update-{}", Uuid::new_v4()));
        let store = Store::open(root.clone()).unwrap();
        let mut manifest: Value =
            serde_json::from_str(include_str!("../../tests/fixtures/surface/manifest.json"))
                .unwrap();
        let original = fixture(&root, &manifest, None);
        let original_digest = format!("{:x}", Sha256::digest(std::fs::read(&original).unwrap()));
        manifest["version"] = json!("0.2.0");
        let update = std::fs::read(fixture(&root, &manifest, None)).unwrap();
        let stage_update =
            || stage_bytes_checked(&store, update.clone(), Some(&original_digest), |_| Ok(()));
        assert!(stage_update().err().unwrap().starts_with("CONFLICT:"));

        import(&store, &original).unwrap();
        let staged = stage_update().unwrap();
        assert_eq!(activate(&store, &staged).unwrap().version, "0.2.0");
        assert!(stage_update().err().unwrap().starts_with("CONFLICT:"));
        assert_eq!(
            store.snapshot().unwrap()["packages"][0]["digest"],
            staged.digest
        );
    }

    #[test]
    fn upgrade_rejects_old_page_handshake_and_concurrent_configuration_changes() {
        let root = std::env::temp_dir().join(format!("souldesk-upgrade-race-{}", Uuid::new_v4()));
        let store = Store::open(root.clone()).unwrap();
        let mut manifest: Value =
            serde_json::from_str(include_str!("../../tests/fixtures/surface/manifest.json"))
                .unwrap();
        import(&store, &fixture(&root, &manifest, None)).unwrap();
        let id = create_instance(&store, "local.fixture.surface").unwrap();
        let sessions = Sessions::default();
        let old = open_session(&store, &sessions, "main", &id).unwrap();
        manifest["version"] = json!("0.2.0");
        let staged = stage(&store, &fixture(&root, &manifest, None)).unwrap();
        gateway(
            &store,
            &sessions,
            "main",
            old["token"].as_str().unwrap(),
            "storage.set",
            json!({"edited":"试加载期间的修改"}),
        )
        .unwrap();
        assert!(activate_sessions(&store, &sessions, &staged).is_err());
        assert!(gateway(
            &store,
            &sessions,
            "main",
            old["token"].as_str().unwrap(),
            "settings.get",
            Value::Null
        )
        .is_ok());
        let staged = stage(&store, &fixture(&root, &manifest, None)).unwrap();
        activate_sessions(&store, &sessions, &staged).unwrap();
        assert!(
            open_session_expected(&store, &sessions, "main", &id, old["digest"].as_str()).is_err()
        );
        assert!(gateway(
            &store,
            &sessions,
            "main",
            old["token"].as_str().unwrap(),
            "settings.get",
            Value::Null
        )
        .is_err());
        assert_eq!(
            store
                .db
                .lock()
                .unwrap()
                .query_row(
                    "SELECT storage FROM widget_upgrade_snapshots WHERE instance_id=?1",
                    [&id],
                    |r| r.get::<_, String>(0)
                )
                .unwrap(),
            json!({"edited":"试加载期间的修改"}).to_string()
        );
    }

    #[test]
    fn static_resource_rules_and_html_monitor_preserve_document_mode() {
        assert!(
            static_resource("dist/squidward.m4a"),
            "原来电M4A应允许作为静态音频交付"
        );
        assert!(
            static_resource("dist/hit.mp3"),
            "本地音频应作为静态资源接入"
        );
        assert!(
            static_resource("dist/pomodoro-ding.wav"),
            "原WAV提示音应允许随包交付"
        );
        let html = monitor_html(
            b"<!doctype html><html><head><title>test</title></head></html>".to_vec(),
            "/widget/dist/monitor.js",
        )
        .unwrap();
        assert!(String::from_utf8(html)
            .unwrap()
            .starts_with("<!doctype html><script"));
        let root = std::env::temp_dir().join(format!("souldesk-static-{}", Uuid::new_v4()));
        let store = Store::open(root.clone()).unwrap();
        let manifest: Value =
            serde_json::from_str(include_str!("../../tests/fixtures/surface/manifest.json"))
                .unwrap();
        assert!(stage(&store, &fixture(&root, &manifest, Some("dist/backend.dll"))).is_err());
        let staged = stage(&store, &fixture(&root, &manifest, None)).unwrap();
        activate(&store, &staged).unwrap();
        std::fs::write(
            staged.directory.join("dist/legacy.exe"),
            "旧包中的非页面文件",
        )
        .unwrap();
        assert!(resource(&store, "local.fixture.surface/dist/legacy.exe").is_err());
        let preview = Arc::new(Mutex::new(Preview {
            settings: initial_settings(&staged.manifest),
            package: staged,
            storage: json!({}),
            ready_since: None,
            failure: None,
        }));
        let sessions = Sessions::default();
        let session =
            open_preview(&sessions, "trial-ready", "trial-ready", preview.clone()).unwrap();
        gateway(
            &store,
            &sessions,
            "trial-ready",
            session["token"].as_str().unwrap(),
            "settings.get",
            Value::Null,
        )
        .unwrap();
        assert!(preview.lock().unwrap().ready_since.is_none());
        gateway(
            &store,
            &sessions,
            "trial-ready",
            session["token"].as_str().unwrap(),
            "runtime.ready",
            Value::Null,
        )
        .unwrap();
        assert!(preview.lock().unwrap().ready_since.is_some());
    }

    #[test]
    fn only_declared_content_packages_can_load_https_images_and_versions_keep_their_own_policy() {
        let root = std::env::temp_dir().join(format!("souldesk-image-policy-{}", Uuid::new_v4()));
        let store = Store::open(root.clone()).unwrap();
        let mut manifest: Value =
            serde_json::from_str(include_str!("../../tests/fixtures/surface/manifest.json"))
                .unwrap();
        let baseline = stage(&store, &fixture(&root, &manifest, None)).unwrap();
        activate(&store, &baseline).unwrap();
        assert_eq!(
            resource_csp(&store, "local.fixture.surface/dist/index.html"),
            COMPONENT_CSP
        );
        manifest["version"] = json!("2.0.0");
        manifest["capabilities"] = json!(["storage.instance", "content.read"]);
        let content = stage(&store, &fixture(&root, &manifest, None)).unwrap();
        activate(&store, &content).unwrap();
        assert!(
            resource_csp(&store, "local.fixture.surface/dist/index.html")
                .contains("img-src 'self' data: https:")
        );
        assert_eq!(
            resource_csp(
                &store,
                &format!("local.fixture.surface/{}/dist/index.html", baseline.digest)
            ),
            COMPONENT_CSP
        );
        assert!(resource_csp(
            &store,
            &format!("local.fixture.surface/{}/dist/index.html", content.digest)
        )
        .contains("connect-src 'none'"));
        assert_eq!(
            resource_csp(&store, "unknown/dist/index.html"),
            COMPONENT_CSP
        );
        manifest["version"] = json!("3.0.0");
        manifest["capabilities"] = json!(["storage.instance", "assets.local"]);
        let local = stage(&store, &fixture(&root, &manifest, None)).unwrap();
        activate(&store, &local).unwrap();
        let policy = resource_csp(&store, "local.fixture.surface/dist/index.html");
        assert!(policy.contains("connect-src 'self'"));
        assert!(policy.contains("worker-src 'self' blob:"));
        assert!(policy.contains("wasm-unsafe-eval"));
        assert!(
            policy.contains("'unsafe-eval'"),
            "固定字体子集库使用动态函数包装WASM调用"
        );
        assert!(
            !policy.contains("data: https:"),
            "本地资产能力不授予外部图片"
        );
    }
    #[test]
    fn scoped_assets_upgrade_keeps_old_resource_policy_and_rejects_invalid_declarations() {
        let root = std::env::temp_dir().join(format!("souldesk-assets-policy-{}", Uuid::new_v4()));
        let store = Store::open(root.clone()).unwrap();
        let mut manifest: Value =
            serde_json::from_str(include_str!("../../tests/fixtures/surface/manifest.json"))
                .unwrap();
        manifest["capabilities"] = json!(["storage.instance", "assets.local"]);
        let old = stage(&store, &fixture(&root, &manifest, Some("dist/old.css"))).unwrap();
        activate(&store, &old).unwrap();
        let old_policy = resource_csp(
            &store,
            &format!("local.fixture.surface/{}/dist/index.html", old.digest),
        );
        manifest["version"] = json!("2.0.0");
        manifest["capabilities"] = json!(["storage.instance", "assets.scoped", "styles.inline"]);
        let new = stage(&store, &fixture(&root, &manifest, Some("dist/new.css"))).unwrap();
        activate(&store, &new).unwrap();
        let current = resource_csp(&store, "local.fixture.surface/dist/index.html");
        assert!(current.contains("style-src 'self' 'unsafe-inline'"));
        assert!(current.contains("worker-src 'none'"));
        assert!(!current.contains("unsafe-eval") && !current.contains("blob:"));
        assert_eq!(
            resource_csp(
                &store,
                &format!("local.fixture.surface/{}/dist/index.html", new.digest)
            ),
            current
        );
        assert_eq!(
            resource_csp(
                &store,
                &format!("local.fixture.surface/{}/dist/index.html", old.digest)
            ),
            old_policy
        );
        assert!(
            old_policy.contains("worker-src 'self' blob:") && old_policy.contains("'unsafe-eval'")
        );
        let (bytes, mime, policy) = resource_with_policy(
            &store,
            &format!("local.fixture.surface/{}/dist/old.css", old.digest),
        )
        .unwrap();
        assert_eq!(bytes, b"bad");
        assert_eq!(mime, "text/css");
        assert_eq!(policy, old_policy);
        assert!(resource_with_policy(&store, "local.fixture.surface/dist/old.css").is_err());
        assert_eq!(
            resource_with_policy(&store, "local.fixture.surface/dist/new.css")
                .unwrap()
                .2,
            current
        );
        manifest["version"] = json!("3.0.0");
        for capabilities in [
            json!(["assets.scoped", "assets.local"]),
            json!(["runtime.eval"]),
        ] {
            manifest["capabilities"] = capabilities;
            assert!(stage(&store, &fixture(&root, &manifest, None))
                .err()
                .unwrap()
                .starts_with("CAPABILITY_DENIED:"));
            assert_eq!(
                resource_csp(&store, "local.fixture.surface/dist/index.html"),
                current
            );
        }
    }

    #[test]
    fn content_manifest_rejects_mixed_legacy_and_scoped_permissions() {
        let mut manifest: Manifest =
            serde_json::from_str(include_str!("../../tests/fixtures/surface/manifest.json"))
                .unwrap();
        let legacy = crate::component_registry::LEGACY_CONTENT_READ;
        for capability in [
            crate::component_registry::HTTPS_IMAGES,
            "content.source.itime-calendar",
        ] {
            manifest.capabilities = vec![capability.into()];
            assert!(validate_manifest(&manifest).is_ok());
            manifest.capabilities.push(legacy.into());
            assert!(validate_manifest(&manifest)
                .unwrap_err()
                .contains("不能与细分"));
        }
    }

    #[test]
    fn embedded_web_policy_is_separate_from_native_and_dynamic_code_permissions() {
        let root = std::env::temp_dir().join(format!("souldesk-embed-policy-{}", Uuid::new_v4()));
        let store = Store::open(root.clone()).unwrap();
        let mut manifest: Value =
            serde_json::from_str(include_str!("../../tests/fixtures/surface/manifest.json"))
                .unwrap();
        manifest["capabilities"] = json!([
            "storage.instance",
            "web.embed",
            "clipboard.read",
            "clipboard.write"
        ]);
        let embedded = stage(&store, &fixture(&root, &manifest, None)).unwrap();
        activate(&store, &embedded).unwrap();
        let policy = resource_csp(&store, "local.fixture.surface/dist/index.html");
        assert!(policy.contains("frame-src https:"));
        assert!(policy.contains("connect-src 'none'"));
        assert!(!policy.contains("'unsafe-eval'"));
    }
    #[test]
    fn ai_graphics_policy_allows_engine_styles_but_no_scripts_network_workers_or_remote_images() {
        let root =
            std::env::temp_dir().join(format!("souldesk-ai-graphics-policy-{}", Uuid::new_v4()));
        let store = Store::open(root.clone()).unwrap();
        let mut manifest: Value =
            serde_json::from_str(include_str!("../../tests/fixtures/surface/manifest.json"))
                .unwrap();
        manifest["capabilities"] = json!(["storage.instance", "ai.generate"]);
        let candidate = stage(&store, &fixture(&root, &manifest, None)).unwrap();
        activate(&store, &candidate).unwrap();
        let policy = resource_csp(&store, "local.fixture.surface/dist/index.html");
        assert!(
            policy.contains("style-src 'self' 'unsafe-inline'"),
            "真实图形引擎动态SVG样式须可用"
        );
        assert!(policy.contains("script-src 'self';"));
        assert!(policy.contains("connect-src 'none'"));
        assert!(policy.contains("frame-src 'none'"));
        assert!(policy.contains("img-src 'self' data:"));
        assert!(
            !policy.contains("unsafe-eval")
                && !policy.contains("blob:")
                && !policy.contains("https:")
                && !policy.contains("worker-src")
        );
    }
    #[test]
    fn identical_package_reimport_keeps_live_sessions_and_preview_obeys_capabilities() {
        let root = std::env::temp_dir().join(format!("souldesk-reimport-{}", Uuid::new_v4()));
        let store = Store::open(root.clone()).unwrap();
        let manifest: Value =
            serde_json::from_str(include_str!("../../tests/fixtures/surface/manifest.json"))
                .unwrap();
        let path = fixture(&root, &manifest, None);
        import(&store, &path).unwrap();
        let id = create_instance(&store, "local.fixture.surface").unwrap();
        let sessions = Sessions::default();
        let session = open_session(&store, &sessions, "main", &id).unwrap();
        let staged = stage(&store, &path).unwrap();
        activate_sessions(&store, &sessions, &staged).unwrap();
        assert!(gateway(
            &store,
            &sessions,
            "main",
            session["token"].as_str().unwrap(),
            "settings.get",
            Value::Null
        )
        .is_ok());
        let mut unprivileged = staged;
        unprivileged.manifest.capabilities.clear();
        let preview = Arc::new(Mutex::new(Preview {
            settings: initial_settings(&unprivileged.manifest),
            package: unprivileged,
            storage: json!({}),
            ready_since: None,
            failure: None,
        }));
        let session = open_preview(&sessions, "trial-cap", "trial-cap", preview).unwrap();
        assert!(gateway(
            &store,
            &sessions,
            "trial-cap",
            session["token"].as_str().unwrap(),
            "settings.get",
            Value::Null
        )
        .is_err());
    }

    #[test]
    fn instance_layout_is_validated_and_removal_only_invalidates_its_own_session() {
        let root = std::env::temp_dir().join(format!("souldesk-layout-{}", Uuid::new_v4()));
        let store = Store::open(root.clone()).unwrap();
        let manifest: Value =
            serde_json::from_str(include_str!("../../tests/fixtures/surface/manifest.json"))
                .unwrap();
        import(&store, &fixture(&root, &manifest, None)).unwrap();
        let a = create_instance(&store, "local.fixture.surface").unwrap();
        let b = create_instance(&store, "local.fixture.surface").unwrap();
        let sessions = Sessions::default();
        let sa = open_session(&store, &sessions, "main", &a).unwrap();
        let sb = open_session(&store, &sessions, "main", &b).unwrap();
        set_instance_size(&store, &a, 400, 300).unwrap();
        assert!(set_instance_size(&store, &a, 1, 1).is_err());
        reorder_instances(&store, &[b.clone(), a.clone()]).unwrap();
        assert!(reorder_instances(&store, &[a.clone(), a.clone()]).is_err());
        assert_eq!(store.snapshot().unwrap()["instances"][0]["id"], b);
        remove_instance(&store, &sessions, &a).unwrap();
        assert!(gateway(
            &store,
            &sessions,
            "main",
            sa["token"].as_str().unwrap(),
            "settings.get",
            Value::Null
        )
        .is_err());
        assert!(gateway(
            &store,
            &sessions,
            "main",
            sb["token"].as_str().unwrap(),
            "settings.get",
            Value::Null
        )
        .is_ok());
        assert!(unregister_package(&store, "local.fixture.surface").is_err());
        remove_instance(&store, &sessions, &b).unwrap();
        unregister_package(&store, "local.fixture.surface").unwrap();
        assert!(store.snapshot().unwrap()["packages"]
            .as_array()
            .unwrap()
            .is_empty());
        assert_eq!(
            store
                .db
                .lock()
                .unwrap()
                .query_row("SELECT COUNT(*) FROM widget_versions", [], |r| r
                    .get::<_, u64>(0))
                .unwrap(),
            1
        );
    }

    fn fixture(root: &Path, manifest: &Value, extra: Option<&str>) -> PathBuf {
        let path = root.join(format!("{}.zip", Uuid::new_v4()));
        let mut zip = zip::ZipWriter::new(std::fs::File::create(&path).unwrap());
        let options = zip::write::SimpleFileOptions::default();
        zip.start_file("manifest.json", options).unwrap();
        zip.write_all(manifest.to_string().as_bytes()).unwrap();
        zip.start_file("dist/index.html", options).unwrap();
        zip.write_all(b"<!doctype html><title>test</title>")
            .unwrap();
        if let Some(extra) = extra {
            zip.start_file(extra, options).unwrap();
            zip.write_all(b"bad").unwrap();
        }
        zip.finish().unwrap();
        path
    }

    #[test]
    fn independent_instances_sessions_and_invalid_upgrade() {
        let root = std::env::temp_dir().join(format!("souldesk-g0-{}", Uuid::new_v4()));
        let store = Store::open(root.clone()).unwrap();
        let manifest: Value =
            serde_json::from_str(include_str!("../../tests/fixtures/surface/manifest.json"))
                .unwrap();
        let package = fixture(&root, &manifest, None);
        import(&store, &package).unwrap();
        let a = create_instance(&store, "local.fixture.surface").unwrap();
        let b = create_instance(&store, "local.fixture.surface").unwrap();
        let sessions = Sessions::default();
        let sa = open_session(&store, &sessions, "main", &a).unwrap();
        let sb = open_session(&store, &sessions, "main", &b).unwrap();
        let token = sa["token"].as_str().unwrap();
        gateway(
            &store,
            &sessions,
            "main",
            token,
            "settings.update",
            json!({"title":"实例甲","showSeconds":false}),
        )
        .unwrap();
        let value = gateway(
            &store,
            &sessions,
            "main",
            sb["token"].as_str().unwrap(),
            "settings.get",
            Value::Null,
        )
        .unwrap();
        assert_eq!(value["title"], "测试标题");
        assert!(gateway(
            &store,
            &sessions,
            "other",
            token,
            "settings.get",
            Value::Null
        )
        .is_err());
        assert!(gateway(&store, &sessions, "main", token, "shell.exec", Value::Null).is_err());
        assert!(gateway(
            &store,
            &sessions,
            "main",
            token,
            "settings.update",
            json!({"instanceId":b})
        )
        .is_err());
        let fresh = open_session(&store, &sessions, "main", &a).unwrap();
        assert!(gateway(
            &store,
            &sessions,
            "main",
            token,
            "settings.get",
            Value::Null
        )
        .is_err());
        assert_eq!(
            gateway(
                &store,
                &sessions,
                "main",
                fresh["token"].as_str().unwrap(),
                "settings.get",
                Value::Null
            )
            .unwrap()["title"],
            "实例甲"
        );
        let token = fresh["token"].as_str().unwrap();
        assert!(!set_floating(&store, &sessions, &a, true).unwrap());
        assert!(gateway(
            &store,
            &sessions,
            "main",
            token,
            "settings.get",
            Value::Null
        )
        .is_err());
        assert!(open_session(&store, &sessions, "main", &a).is_err());
        let float_session = open_session(&store, &sessions, &format!("float-{a}"), &a).unwrap();
        assert_eq!(
            gateway(
                &store,
                &sessions,
                &format!("float-{a}"),
                float_session["token"].as_str().unwrap(),
                "settings.get",
                Value::Null
            )
            .unwrap()["title"],
            "实例甲"
        );
        let bad = fixture(&root, &manifest, Some("../escape.txt"));
        assert!(import(&store, &bad).is_err());
        let mut incompatible = manifest.clone();
        incompatible["hostApiMajor"] = json!(2);
        assert!(import(&store, &fixture(&root, &incompatible, None)).is_err());
        assert!(resource(&store, "local.fixture.surface/dist/index.html").is_ok());
        assert!(resource(&store, "local.fixture.surface/dist/%2e%2e/manifest.json").is_err());
        drop(store);
        let reopened = Store::open(root).unwrap();
        assert_eq!(
            reopened.snapshot().unwrap()["instances"][0]["floating"],
            true
        );
        assert_eq!(
            reopened.snapshot().unwrap()["instances"][0]["settings"]["title"],
            "实例甲"
        );
    }
    #[test]
    fn paths_reject_windows_escape() {
        for p in [
            "../x",
            "dist/../x",
            "C:/a",
            "dist\\a",
            "dist/CON.txt",
            "dist/a.",
            "dist/%2e%2e/x",
            "/x",
        ] {
            assert!(!safe_path(p), "{p}");
        }
        assert!(safe_path("dist/assets/app.js"));
    }
    #[test]
    fn configuration_boundaries() {
        let s = json!({"properties":{"name":{"type":"string","maxLength":3},"seconds":{"type":"boolean"}},"additionalProperties":false,"type":"object"});
        assert!(validate_settings(&s, &json!({"name":"时钟","seconds":true})).is_ok());
        assert!(validate_settings(&s, &json!({"name":"1234"})).is_err());
        assert!(validate_settings(&s, &json!({"other":true})).is_err());
        assert!(validate_settings(&s, &json!({"seconds":1})).is_err());
    }

    #[test]
    fn malformed_configuration_contract_is_rejected_before_registration() {
        let baseline: Manifest =
            serde_json::from_str(include_str!("../../tests/fixtures/surface/manifest.json"))
                .unwrap();
        for schema in [
            json!({"type":"object","additionalProperties":false,"properties":{"x":{"type":"boolean","default":"yes"}}}),
            json!({"type":"object","additionalProperties":false,"properties":{"x":{"type":"string","maxLength":"3"}}}),
            json!({"type":"object","additionalProperties":false,"properties":{"x":{"type":"number","minimum":10,"maximum":2}}}),
            json!({"type":"object","additionalProperties":false,"properties":{"x":{"type":"number","minimum":"zero"}}}),
            json!({"type":"object","additionalProperties":false,"properties":{},"required":["missing"]}),
            json!({"type":"object","additionalProperties":false,"properties":{},"required":"name"}),
            json!({"type":"object","additionalProperties":false,"properties":{"x":{"type":"string"}},"required":["x"]}),
        ] {
            let mut manifest = baseline.clone();
            manifest.settings_schema = schema.clone();
            assert!(
                validate_manifest(&manifest).is_err(),
                "不应安装无法产生有效初始配置的清单：{schema}"
            );
        }
    }

    #[test]
    fn integer_settings_follow_numeric_semantics_and_js_safe_range() {
        let schema = json!({"type":"object","additionalProperties":false,"properties":{"count":{"type":"integer"}}});
        assert!(validate_settings(&schema, &json!({"count":1.0})).is_ok());
        assert!(validate_settings(&schema, &json!({"count":1.5})).is_err());
        assert!(validate_settings(&schema, &json!({"count":9007199254740992_u64})).is_err());
    }

    #[test]
    fn compatible_upgrade_preserves_instances_and_incompatible_upgrade_keeps_old_version() {
        let root = std::env::temp_dir().join(format!("souldesk-upgrade-{}", Uuid::new_v4()));
        let store = Store::open(root.clone()).unwrap();
        let baseline: Value =
            serde_json::from_str(include_str!("../../tests/fixtures/surface/manifest.json"))
                .unwrap();
        import(&store, &fixture(&root, &baseline, None)).unwrap();
        let id = create_instance(&store, "local.fixture.surface").unwrap();
        let sessions = Sessions::default();
        let session = open_session(&store, &sessions, "main", &id).unwrap();
        gateway(
            &store,
            &sessions,
            "main",
            session["token"].as_str().unwrap(),
            "settings.update",
            json!({"title":"自定义名称","showSeconds":true}),
        )
        .unwrap();
        gateway(
            &store,
            &sessions,
            "main",
            session["token"].as_str().unwrap(),
            "storage.set",
            json!({"note":"不能丢失"}),
        )
        .unwrap();
        let mut next = baseline.clone();
        next["version"] = json!("0.2.0");
        next["settingsSchema"]["properties"]["zone"] = json!({"type":"string","default":"UTC"});
        import(&store, &fixture(&root, &next, None)).unwrap();
        let value = store.snapshot().unwrap();
        assert_eq!(value["packages"][0]["version"], "0.2.0");
        assert_eq!(
            value["instances"][0]["settings"],
            json!({"title":"自定义名称","showSeconds":true,"zone":"UTC"})
        );
        let db = store.db.lock().unwrap();
        assert_eq!(
            db.query_row(
                "SELECT storage FROM widget_instances WHERE id=?1",
                [&id],
                |r| r.get::<_, String>(0)
            )
            .unwrap(),
            json!({"note":"不能丢失"}).to_string()
        );
        assert_eq!(
            db.query_row(
                "SELECT COUNT(*) FROM widget_versions WHERE package_id='local.fixture.surface'",
                [],
                |r| r.get::<_, u64>(0)
            )
            .unwrap(),
            2
        );
        drop(db);
        let mut incompatible = next.clone();
        incompatible["version"] = json!("0.3.0");
        incompatible["settingsSchema"]["properties"]["title"] =
            json!({"type":"integer","default":1});
        assert!(import(&store, &fixture(&root, &incompatible, None)).is_err());
        assert_eq!(store.snapshot().unwrap()["packages"], value["packages"]);
        assert_eq!(store.snapshot().unwrap()["instances"], value["instances"]);
        assert!(import(&store, &fixture(&root, &baseline, None)).is_err());
        let mut replaced = next;
        replaced["name"] = json!("同版本的不同内容");
        assert!(import(&store, &fixture(&root, &replaced, None)).is_err());
    }

    #[test]
    fn staged_preview_writes_never_change_active_instances_and_commit_failures_roll_back() {
        let root = std::env::temp_dir().join(format!("souldesk-staging-{}", Uuid::new_v4()));
        let store = Store::open(root.clone()).unwrap();
        let baseline: Value =
            serde_json::from_str(include_str!("../../tests/fixtures/surface/manifest.json"))
                .unwrap();
        import(&store, &fixture(&root, &baseline, None)).unwrap();
        let id = create_instance(&store, "local.fixture.surface").unwrap();
        let before = store.snapshot().unwrap();
        let mut next = baseline.clone();
        next["version"] = json!("0.2.0");
        let staged = stage(&store, &fixture(&root, &next, None)).unwrap();
        assert_eq!(store.snapshot().unwrap(), before);
        let preview = Arc::new(Mutex::new(Preview {
            package: staged.clone(),
            settings: initial_settings(&staged.manifest),
            storage: json!({}),
            ready_since: None,
            failure: None,
        }));
        let sessions = Sessions::default();
        assert!(open_preview(&sessions, "main", "trial-test", preview.clone()).is_err());
        let session = open_preview(&sessions, "trial-test", "trial-test", preview).unwrap();
        gateway(
            &store,
            &sessions,
            "trial-test",
            session["token"].as_str().unwrap(),
            "settings.update",
            json!({"title":"试加载写入","showSeconds":true}),
        )
        .unwrap();
        gateway(
            &store,
            &sessions,
            "trial-test",
            session["token"].as_str().unwrap(),
            "storage.set",
            json!({"test":true}),
        )
        .unwrap();
        assert!(gateway(
            &store,
            &sessions,
            "trial-test",
            session["token"].as_str().unwrap(),
            "notifications.test",
            Value::Null
        )
        .is_err());
        assert_eq!(store.snapshot().unwrap(), before);
        // 模拟实例配置已更新后，登记新版本时磁盘/约束失败；整个事务必须回滚。
        store.db.lock().unwrap().execute_batch("CREATE TRIGGER reject_upgrade BEFORE UPDATE ON widget_packages BEGIN SELECT RAISE(ABORT,'test write failure'); END;").unwrap();
        assert!(activate(&store, &staged).is_err());
        assert_eq!(store.snapshot().unwrap(), before);
        let active = open_session(&store, &sessions, "main", &id).unwrap();
        assert!(resource(&store, active["resourcePath"].as_str().unwrap()).is_ok());
    }
}
