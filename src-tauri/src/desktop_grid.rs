use crate::AppResult;
use tauri::AppHandle;

pub(crate) fn restore(app: &AppHandle) -> AppResult<()> {
    #[cfg(not(windows))]
    {
        let _ = app;
        Err("桌面格子需要 Windows".into())
    }
    #[cfg(windows)]
    {
        use crate::Core;
        use std::process::Command;
        use tauri::Manager;

        let core = app.state::<Core>();
        let root = local_grid_path(&core.store.root.join("desktop-grid"))?;
        let isolated = core.integration.is_some() || core.verification.is_some();
        let mut command = Command::new(prepare(&root, false)?);
        command.arg("--restore");
        command.arg(root);
        if isolated {
            command.arg("--isolated");
        }
        command
            .spawn()
            .map_err(|error| format!("无法启动桌面格子：{error}"))?;
        Ok(())
    }
}

#[derive(serde::Deserialize, serde::Serialize)]
#[serde(rename_all = "PascalCase", deny_unknown_fields)]
struct GridSelection {
    path: String,
    tab: Option<String>,
}

#[derive(serde::Deserialize, serde::Serialize)]
#[serde(rename_all = "PascalCase", deny_unknown_fields)]
struct StackRule {
    name: String,
    extensions: Vec<String>,
}

#[derive(serde::Deserialize, serde::Serialize)]
#[serde(rename_all = "PascalCase", deny_unknown_fields)]
pub(crate) struct SettingsRequest {
    action: String,
    key: Option<String>,
    value: Option<String>,
    #[serde(rename = "Box")]
    box_id: Option<String>,
    tab: Option<String>,
    selection: Option<Vec<GridSelection>>,
    rule: Option<StackRule>,
}

#[tauri::command]
pub(crate) async fn desktop_grid_settings(
    app: AppHandle,
    window: tauri::WebviewWindow,
    request: SettingsRequest,
) -> AppResult<serde_json::Value> {
    if window.label() != "main" {
        return Err("CAPABILITY_DENIED: 仅主设置窗口可操作桌面格子".into());
    }
    #[cfg(windows)]
    {
        tauri::async_runtime::spawn_blocking(move || request_settings(&app, request))
            .await
            .map_err(|error| error.to_string())?
    }
    #[cfg(not(windows))]
    {
        let _ = (app, request);
        Err("桌面格子需要 Windows".into())
    }
}

#[cfg(windows)]
fn request_settings(app: &AppHandle, request: SettingsRequest) -> AppResult<serde_json::Value> {
    use crate::Core;
    use serde_json::Value;
    use std::{
        fs,
        path::PathBuf,
        process::{Child, Command},
        sync::Mutex,
        thread,
        time::{Duration, Instant},
    };
    use tauri::Manager;

    struct Controller {
        child: Child,
        directory: PathBuf,
    }
    static CONTROLLER: Mutex<Option<Controller>> = Mutex::new(None);

    let core = app.state::<Core>();
    let root = local_grid_path(&core.store.root.join("desktop-grid"))?;
    let isolated = core.integration.is_some() || core.verification.is_some();
    let status_only = request.action == "status";
    let mut controller = if status_only {
        CONTROLLER.try_lock().map_err(|_| "正在处理格子设置")?
    } else {
        CONTROLLER.lock().map_err(|_| "桌面格子连接状态不可用")?
    };
    let running = if let Some(process) = controller.as_mut() {
        process
            .child
            .try_wait()
            .map_err(|error| error.to_string())?
            .is_none()
    } else {
        false
    };
    if !running {
        // 运行状态仅查询已有会话，不能因查看状态而启动格子或注册快捷键。
        if status_only {
            return Ok(serde_json::json!({"Phase":"stopped"}));
        }
        let directory = app
            .path()
            .resource_dir()
            .map_err(|error| error.to_string())?
            .join("desktop-grid-winui");
        let renderer = directory.join("SoulDeskGridWinUI.exe");
        let has_renderer =
            !isolated && renderer.is_file() && directory.join("SoulDeskGridWinUI.dll").is_file();
        let session = uuid::Uuid::new_v4().simple().to_string();
        let directory = root.join(format!("host-{session}"));
        fs::create_dir_all(&directory).map_err(|error| error.to_string())?;
        let mut command = Command::new(prepare(&root, has_renderer)?);
        command.arg("--open").arg(&root).args([
            "--host-requests",
            &session,
            "--parent",
            &std::process::id().to_string(),
            "0",
        ]);
        if isolated {
            command.arg("--isolated");
        }
        if has_renderer {
            command
                .arg("--renderer-exe")
                .arg(local_grid_path(&renderer)?);
        }
        let child = command
            .spawn()
            .map_err(|error| format!("无法启动桌面格子：{error}"))?;
        *controller = Some(Controller { child, directory });
    }

    let controller = controller.as_mut().ok_or("桌面格子进程未启动")?;
    let request_path = controller.directory.join("request.json");
    let reply_path = controller.directory.join("reply.json");
    let pending = controller.directory.join("request.pending");
    let id = uuid::Uuid::new_v4().simple().to_string();
    let limit = match &request.selection {
        Some(items)
            if request.action == "command"
                && matches!(
                    request.key.as_deref(),
                    Some("pick" | "release" | "organize")
                )
                && (1..=4096).contains(&items.len()) =>
        {
            4 * 1024 * 1024
        }
        Some(_) => return Err("桌面格子文件选择无效".into()),
        None => 4096,
    };
    let mut payload = serde_json::to_value(request).map_err(|error| error.to_string())?;
    payload["Id"] = Value::String(id.clone());
    let payload = serde_json::to_vec(&payload).map_err(|error| error.to_string())?;
    if payload.len() > limit {
        return Err("桌面格子设置请求过大".into());
    }
    fs::write(&pending, payload).map_err(|error| error.to_string())?;
    fs::rename(&pending, &request_path).map_err(|error| error.to_string())?;
    let deadline = Instant::now() + Duration::from_secs(if status_only { 2 } else { 8 });
    loop {
        let reply = fs::read(&reply_path)
            .ok()
            .and_then(|data| serde_json::from_slice::<Value>(&data).ok())
            .filter(|reply| reply["Id"].as_str() == Some(id.as_str()));
        if let Some(mut reply) = reply {
            let _ = fs::remove_file(&reply_path);
            if let Some(error) = reply["Error"].as_str() {
                return Err(error.to_owned());
            }
            return Ok(reply["State"].take());
        }
        if controller
            .child
            .try_wait()
            .map_err(|error| error.to_string())?
            .is_some()
            || Instant::now() >= deadline
        {
            let _ = fs::remove_file(&request_path);
            return Err("桌面格子未响应，请重新打开设置页后再试。".into());
        }
        thread::sleep(Duration::from_millis(35));
    }
}

#[cfg(windows)]
fn local_grid_path(path: &std::path::Path) -> AppResult<std::path::PathBuf> {
    use std::path::{Component, PathBuf, Prefix};

    // Tauri 的安装资源路径经过规范化。格子引擎只接受带盘符的传统 Win32 路径。
    let mut parts = path.components();
    match (parts.next(), parts.next()) {
        (Some(Component::Prefix(prefix)), Some(Component::RootDir)) => match prefix.kind() {
            Prefix::Disk(_) => Ok(path.to_owned()),
            Prefix::VerbatimDisk(letter) => {
                let mut result = PathBuf::from(format!("{}:\\", char::from(letter)));
                result.extend(parts);
                Ok(result)
            }
            _ => Err("桌面格子需要使用本机磁盘路径。".into()),
        },
        _ => Err("桌面格子需要使用本机磁盘路径。".into()),
    }
}

pub(crate) fn preview(root: &std::path::Path) -> AppResult<()> {
    #[cfg(not(windows))]
    {
        let _ = root;
        Err("桌面格子需要 Windows".into())
    }
    #[cfg(all(windows, not(feature = "desktop-grid-winui-preview")))]
    {
        std::process::Command::new(prepare(root, false)?)
            .arg("--open")
            .arg(root)
            .args(["--isolated", "--demo"])
            .spawn()
            .map_err(|error| format!("无法启动格子体验：{error}"))?;
        Ok(())
    }
    #[cfg(all(windows, feature = "desktop-grid-winui-preview"))]
    {
        run_winui_preview(root)
    }
}

#[cfg(all(windows, feature = "desktop-grid-winui-preview"))]
fn run_winui_preview(root: &std::path::Path) -> AppResult<()> {
    use sha2::{Digest, Sha256};
    use std::{env, fs, process::Command};

    let executable = env::current_exe().map_err(|error| error.to_string())?;
    let directory = executable
        .parent()
        .ok_or("找不到 SoulDesk 调试包目录")?
        .join("desktop-grid-winui");
    // 只接受在正常 Explorer 桌面通过鼠标拖放、折叠和退出验收的版本。
    for (file, expected) in [
        (
            "SoulDeskGridWinUI.exe",
            "6eab4bb2db251dbff5703afffea794f6ee274231e1a610f950669d2f414c3f80",
        ),
        (
            "SoulDeskGridWinUI.dll",
            "04f1e99cc34388abbe7ba8f92eef07f91ad44c6951d892394b7c52fa6dbbcf3a",
        ),
    ] {
        let bytes = fs::read(directory.join(file))
            .map_err(|error| format!("找不到独立格子程序 {file}：{error}"))?;
        if format!("{:x}", Sha256::digest(bytes)) != expected {
            return Err(format!("独立格子程序与通过验收的版本不一致：{file}"));
        }
    }
    let state = root.join("deskbox-preview-data");
    let status = Command::new(directory.join("SoulDeskGridWinUI.exe"))
        .current_dir(&directory)
        .arg("--souldesk-grid-preview")
        .arg(state)
        .status()
        .map_err(|error| format!("无法启动独立格子程序：{error}"))?;
    if !status.success() {
        return Err(format!("独立格子程序启动或退出失败（{status}）"));
    }
    Ok(())
}

#[cfg(windows)]
fn prepare(root: &std::path::Path, with_guard: bool) -> AppResult<std::path::PathBuf> {
    use sha2::{Digest, Sha256};

    const HELPER: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/desktop-grid.exe"));
    let bin = root.join("bin");
    std::fs::create_dir_all(&bin).map_err(|error| error.to_string())?;
    let version = format!("{:x}", Sha256::digest(HELPER));
    let executable = bin.join(format!("{version}.exe"));
    unpack(&executable, HELPER)?;
    if with_guard {
        unpack(&executable.with_extension("guard.exe"), HELPER)?;
    }
    Ok(executable)
}

#[cfg(windows)]
fn unpack(path: &std::path::Path, bytes: &[u8]) -> AppResult<()> {
    use std::{fs, io::Write};

    if fs::read(path).ok().as_deref() == Some(bytes) {
        return Ok(());
    }
    let pending = path.with_extension(format!("{}.tmp", uuid::Uuid::new_v4()));
    let write = (|| -> std::io::Result<()> {
        let mut file = fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&pending)?;
        file.write_all(bytes)?;
        file.sync_all()?;
        drop(file);
        fs::rename(&pending, path)
    })();
    if let Err(error) = write {
        let _ = fs::remove_file(&pending);
        if fs::read(path).ok().as_deref() != Some(bytes) {
            return Err(format!("无法准备桌面格子：{error}"));
        }
    }
    Ok(())
}
