//! 观察鼠标主键，保留原始事件的系统分发。命中测试在独立工作线程执行。
use crate::{desktop_native, store::err, windows as coordinator, Core};
use std::sync::{
    atomic::{AtomicBool, Ordering},
    mpsc, OnceLock,
};
use std::time::{Duration, Instant};
use tauri::{AppHandle, Manager};
use windows::Win32::{
    Foundation::POINT as AccessiblePoint,
    System::{
        Com::{CoInitializeEx, CoUninitialize, COINIT_MULTITHREADED},
        Variant::VARIANT,
    },
    UI::Accessibility::{
        AccessibleObjectFromPoint, ROLE_SYSTEM_CLIENT, ROLE_SYSTEM_LIST, ROLE_SYSTEM_LISTITEM,
    },
};
use windows_sys::Win32::{
    Foundation::{HWND, LPARAM, LRESULT, POINT, RECT, WPARAM},
    Graphics::Gdi::{PtInRect, ScreenToClient},
    System::{LibraryLoader::GetModuleHandleW, Threading::GetCurrentThreadId},
    UI::{
        Input::KeyboardAndMouse::{
            GetAsyncKeyState, GetDoubleClickTime, VK_CONTROL, VK_MENU, VK_SHIFT,
        },
        WindowsAndMessaging::*,
    },
};

static ENABLED: AtomicBool = AtomicBool::new(true);
static STOPPED: AtomicBool = AtomicBool::new(false);
static CLICKS: OnceLock<mpsc::SyncSender<Click>> = OnceLock::new();
#[derive(Clone, Copy)]
struct Click {
    x: i32,
    y: i32,
    time: u32,
    window: usize,
    scene: u64,
    injected: bool,
    unmodified: bool,
}

pub fn set_enabled(enabled: bool) {
    ENABLED.store(enabled, Ordering::Release);
}
pub struct Listener(u32);
impl Drop for Listener {
    fn drop(&mut self) {
        STOPPED.store(true, Ordering::Release);
        unsafe {
            PostThreadMessageW(self.0, WM_QUIT, 0, 0);
        }
    }
}

// 远控可能注入主键点击。只在面板处于前台时观察这类点击，不用于唤起面板。
fn observe_click(flags: u32, foreground: bool, desktop_double_click: bool) -> bool {
    flags & LLMHF_LOWER_IL_INJECTED == 0
        && (foreground || (flags & LLMHF_INJECTED == 0 && desktop_double_click))
}

unsafe extern "system" fn mouse(code: i32, message: WPARAM, data: LPARAM) -> LRESULT {
    if code >= 0 {
        let primary = if GetSystemMetrics(SM_SWAPBUTTON) != 0 {
            WM_RBUTTONDOWN
        } else {
            WM_LBUTTONDOWN
        };
        if message as u32 == primary {
            let e = &*(data as *const MSLLHOOKSTRUCT);
            let scene = coordinator::panel_scene();
            if observe_click(
                e.flags,
                coordinator::scene_is_foreground(scene),
                ENABLED.load(Ordering::Acquire),
            ) {
                if let Some(tx) = CLICKS.get() {
                    let _ = tx.try_send(Click {
                        x: e.pt.x,
                        y: e.pt.y,
                        time: e.time,
                        window: WindowFromPhysicalPoint(e.pt) as usize,
                        scene,
                        injected: e.flags & LLMHF_INJECTED != 0,
                        unmodified: [VK_CONTROL, VK_MENU, VK_SHIFT]
                            .iter()
                            .all(|key| GetAsyncKeyState(*key as i32) >= 0),
                    });
                }
            }
        }
    }
    CallNextHookEx(std::ptr::null_mut(), code, message, data)
}
fn class(window: HWND) -> String {
    let mut value = [0u16; 128];
    let len = unsafe { GetClassNameW(window, value.as_mut_ptr(), value.len() as i32) };
    String::from_utf16_lossy(&value[..len.max(0) as usize])
}
fn process(window: HWND) -> u32 {
    let mut pid = 0;
    unsafe {
        GetWindowThreadProcessId(window, &mut pid);
    }
    pid
}
#[derive(Clone, Copy, PartialEq, Eq)]
enum DesktopHit {
    Blank,
    Icon,
    Other,
}

fn desktop_hit(click: Click) -> DesktopHit {
    let window = click.window as HWND;
    let point = POINT {
        x: click.x,
        y: click.y,
    };
    unsafe {
        if !click.unmodified || IsWindow(window) == 0 || WindowFromPhysicalPoint(point) != window {
            return DesktopHit::Other;
        }
        let root = GetAncestor(window, GA_ROOT);
        let shell = process(GetShellWindow());
        if shell == 0
            || process(root) != shell
            || !["Progman", "WorkerW"].contains(&class(root).as_str())
        {
            return DesktopHit::Other;
        }
        if process(window) != shell {
            return if GetPropW(
                window,
                windows_sys::w!("SoulDesk.DesktopGrid.ProjectedIcon"),
            )
            .is_null()
            {
                DesktopHit::Other
            } else {
                DesktopHit::Icon
            };
        }
        match class(window).as_str() {
            "Progman" | "WorkerW" | "SHELLDLL_DefView" => DesktopHit::Blank,
            "SysListView32" => {
                if class(GetParent(window)) != "SHELLDLL_DefView" {
                    return DesktopHit::Other;
                }
                let mut accessible = None;
                let mut child = VARIANT::default();
                let point = AccessiblePoint {
                    x: click.x,
                    y: click.y,
                };
                if AccessibleObjectFromPoint(point, &mut accessible, &mut child).is_err() {
                    return DesktopHit::Other;
                }
                let Some(accessible) = accessible else {
                    return DesktopHit::Other;
                };
                let Some(role) = accessible
                    .get_accRole(&child)
                    .ok()
                    .and_then(|role| i32::try_from(&role).ok())
                else {
                    return DesktopHit::Other;
                };
                if WindowFromPhysicalPoint(POINT {
                    x: click.x,
                    y: click.y,
                }) != window
                {
                    return DesktopHit::Other;
                }
                // 图标可能是父列表的子编号，也可能有独立对象；按实际角色排除两种情况。
                let child = i32::try_from(&child).ok();
                if role == ROLE_SYSTEM_LISTITEM as i32 || child.is_some_and(|id| id > 0) {
                    DesktopHit::Icon
                } else if child == Some(0)
                    && (role == ROLE_SYSTEM_LIST as i32 || role == ROLE_SYSTEM_CLIENT as i32)
                {
                    DesktopHit::Blank
                } else {
                    DesktopHit::Other
                }
            }
            _ => DesktopHit::Other,
        }
    }
}

fn outside_panel(app: &AppHandle, click: Click) -> bool {
    let hit = click.window as HWND;
    if click.injected && unsafe { IsWindow(hit) == 0 } {
        return false;
    }
    if let Some(panel) = coordinator::open_panel_window(app) {
        if let Ok(raw) = desktop_native::handle(&panel) {
            let panel = raw as HWND;
            // 面板内的 WebView 和由面板拥有的系统弹窗都属于面板。
            if hit == panel
                || unsafe { IsChild(panel, hit) != 0 || GetAncestor(hit, GA_ROOTOWNER) == panel }
            {
                return false;
            }
        }
    }
    if let Some(main) = app.get_webview_window("main") {
        if let Ok(raw) = desktop_native::handle(&main) {
            let main = raw as HWND;
            let mut point = POINT {
                x: click.x,
                y: click.y,
            };
            let mut area = RECT::default();
            // 管理页内容区由页面区分面板开关和普通外部点击。
            if unsafe {
                GetAncestor(hit, GA_ROOT) == main
                    && ScreenToClient(main, &mut point) != 0
                    && GetClientRect(main, &mut area) != 0
                    && PtInRect(&area, point) != 0
            } {
                return false;
            }
        }
    }
    let pid = process(hit);
    if pid == std::process::id() && class(hit) == "#32768" {
        return false;
    }
    // 托盘图标和它的菜单交给托盘事件，以免开菜单时先收起、选面板时又展开。
    if pid == process(unsafe { GetShellWindow() }) {
        if let Some(rect) = app
            .tray_by_id(crate::MAIN_TRAY)
            .and_then(|tray| tray.rect().ok().flatten())
        {
            let (tauri::Position::Physical(origin), tauri::Size::Physical(size)) =
                (rect.position, rect.size)
            else {
                return true;
            };
            return (i64::from(click.x) - i64::from(origin.x)) as u64 >= u64::from(size.width)
                || (i64::from(click.y) - i64::from(origin.y)) as u64 >= u64::from(size.height);
        }
    }
    true
}

fn same_pair(
    previous: (i32, i32, u32),
    current: (i32, i32, u32),
    max_ms: u32,
    width: i32,
    height: i32,
) -> bool {
    current.2.wrapping_sub(previous.2) <= max_ms
        && current.0.abs_diff(previous.0) <= (width.max(0) / 2) as u32
        && current.1.abs_diff(previous.1) <= (height.max(0) / 2) as u32
}

fn same_system_pair(first: Click, second: Click) -> bool {
    first.injected == second.injected
        && first.window == second.window
        && unsafe {
            same_pair(
                (first.x, first.y, first.time),
                (second.x, second.y, second.time),
                GetDoubleClickTime(),
                GetSystemMetrics(SM_CXDOUBLECLK),
                GetSystemMetrics(SM_CYDOUBLECLK),
            )
        }
}

#[derive(Debug, PartialEq, Eq)]
enum ClickAction {
    Ignore,
    Dismiss,
    WaitForIcon,
    TrackBlank,
}

fn click_action(hit: DesktopHit, outside: bool, injected: bool, double_click: bool) -> ClickAction {
    match hit {
        // 图标双击照常交给桌面。注入的空白点击只按外部单击处理。
        DesktopHit::Icon if outside => ClickAction::WaitForIcon,
        DesktopHit::Blank if !injected && double_click => ClickAction::TrackBlank,
        _ if outside => ClickAction::Dismiss,
        _ => ClickAction::Ignore,
    }
}

fn finish_icon_single_click(app: &AppHandle, click: Click) {
    let result = coordinator::serialized(app, |app| {
        coordinator::dismiss_from_outside(app, click.scene)
    });
    if let Err(error) = result {
        app.state::<Core>().report(error);
    }
}

struct BlankClick {
    click: Click,
    scene_after: u64,
    collapsed: bool,
}

impl BlankClick {
    fn matches_scene(&self, second_scene: u64, current_scene: u64) -> bool {
        // 第二下可能在窗口动作处理前入队，或在第一下改变层级后入队。
        current_scene == self.scene_after
            && [self.click.scene, self.scene_after].contains(&second_scene)
    }
}

pub fn start(app: &AppHandle, enabled: bool) -> Result<Listener, String> {
    set_enabled(enabled);
    let (tx, rx) = mpsc::sync_channel::<Click>(32);
    CLICKS.set(tx).map_err(|_| "桌面双击监听已经启动")?;
    let app = app.clone();
    std::thread::Builder::new()
        .name("desktop-hit-test".into())
        .spawn(move || {
            let initialized = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) }.is_ok();
            if !initialized && ENABLED.load(Ordering::Acquire) {
                app.state::<Core>()
                    .report("桌面双击可访问性初始化失败".into());
            }
            let mut previous: Option<BlankClick> = None;
            let mut pending_icon: Option<(Click, Instant)> = None;
            while !STOPPED.load(Ordering::Acquire) {
                let poll = Duration::from_millis(200);
                let wait = pending_icon.map_or(poll, |(_, deadline)| {
                    poll.min(deadline.saturating_duration_since(Instant::now()))
                });
                let click = match rx.recv_timeout(wait) {
                    Ok(click) => click,
                    Err(mpsc::RecvTimeoutError::Timeout) => {
                        if pending_icon.is_some_and(|(_, deadline)| Instant::now() >= deadline) {
                            if let Some((click, _)) = pending_icon.take() {
                                finish_icon_single_click(&app, click);
                            }
                        }
                        continue;
                    }
                    Err(_) => break,
                };
                let hit = if initialized {
                    desktop_hit(click)
                } else {
                    DesktopHit::Other
                };
                if let Some((first, _)) = pending_icon.take() {
                    if hit == DesktopHit::Icon && same_system_pair(first, click) {
                        continue;
                    }
                    finish_icon_single_click(&app, first);
                }
                let foreground = coordinator::scene_is_foreground(click.scene);
                let outside = foreground && outside_panel(&app, click);
                let action = click_action(
                    hit,
                    outside,
                    click.injected,
                    ENABLED.load(Ordering::Acquire),
                );
                if action == ClickAction::WaitForIcon {
                    // 保留单击的外部处理，确认第二击后将双击完整留给图标。
                    previous = None;
                    pending_icon = Some((
                        click,
                        Instant::now()
                            + Duration::from_millis(u64::from(unsafe { GetDoubleClickTime() })),
                    ));
                    continue;
                }
                let blank = action == ClickAction::TrackBlank;
                let first = previous
                    .take()
                    .filter(|last| blank && same_system_pair(last.click, click));
                if action == ClickAction::Ignore {
                    continue;
                }
                let result = coordinator::serialized(&app, |app| {
                    let current_scene = coordinator::panel_scene();
                    if let Some(first) =
                        first.filter(|first| first.matches_scene(click.scene, current_scene))
                    {
                        // 第一击已立即收起未锁定的面板时，双击的目标状态已经达成。
                        if !first.collapsed
                            && ENABLED.load(Ordering::Acquire)
                            && !coordinator::hidden(app)?
                        {
                            coordinator::toggle_locked_panel(app)?;
                        }
                        return Ok(());
                    }
                    if click.scene == current_scene {
                        if foreground {
                            coordinator::dismiss_from_outside(app, click.scene)?;
                        }
                        if blank {
                            previous = Some(BlankClick {
                                click,
                                scene_after: coordinator::panel_scene(),
                                collapsed: foreground
                                    && coordinator::open_panel_window(app).is_none(),
                            });
                        }
                    }
                    Ok(())
                });
                if let Err(error) = result {
                    app.state::<Core>().report(error);
                }
            }
            if initialized {
                unsafe {
                    CoUninitialize();
                }
            }
        })
        .map_err(err)?;
    let (ready, result) = mpsc::sync_channel(1);
    std::thread::Builder::new()
        .name("desktop-mouse-listener".into())
        .spawn(move || unsafe {
            let hook = SetWindowsHookExW(
                WH_MOUSE_LL,
                Some(mouse),
                GetModuleHandleW(std::ptr::null()),
                0,
            );
            if hook.is_null() {
                let _ = ready.send(Err(format!(
                    "面板鼠标监听失败：{}",
                    std::io::Error::last_os_error()
                )));
                return;
            }
            let mut message = MSG::default();
            PeekMessageW(&mut message, std::ptr::null_mut(), 0, 0, PM_NOREMOVE);
            let _ = ready.send(Ok(GetCurrentThreadId()));
            while GetMessageW(&mut message, std::ptr::null_mut(), 0, 0) > 0 {
                TranslateMessage(&message);
                DispatchMessageW(&message);
            }
            UnhookWindowsHookEx(hook);
        })
        .map_err(err)?;
    result.recv().map_err(err)?.map(Listener)
}
#[cfg(test)]
mod tests {
    use super::*;

    fn click(injected: bool) -> Click {
        Click {
            x: 0,
            y: 0,
            time: 0,
            window: 1,
            scene: 3,
            injected,
            unmodified: true,
        }
    }

    #[test]
    fn injected_clicks_are_observed_only_for_a_foreground_panel() {
        assert!(observe_click(LLMHF_INJECTED, true, false));
        assert!(observe_click(LLMHF_INJECTED, true, true));
        assert!(!observe_click(LLMHF_INJECTED, false, true));
        assert!(!observe_click(
            LLMHF_INJECTED | LLMHF_LOWER_IL_INJECTED,
            true,
            true
        ));
        assert!(observe_click(0, false, true));
        assert!(observe_click(0, true, false));
        assert!(!observe_click(0, false, false));
    }

    #[test]
    fn injected_outside_click_dismisses_without_enabling_blank_double_click() {
        for enabled in [false, true] {
            for hit in [DesktopHit::Other, DesktopHit::Blank] {
                assert_eq!(click_action(hit, true, true, enabled), ClickAction::Dismiss);
                assert_eq!(click_action(hit, false, true, enabled), ClickAction::Ignore);
            }
        }
        assert_eq!(
            click_action(DesktopHit::Blank, false, false, true),
            ClickAction::TrackBlank
        );
        assert_eq!(
            click_action(DesktopHit::Blank, true, false, false),
            ClickAction::Dismiss
        );
    }

    #[test]
    fn icon_click_waits_for_a_double_click_from_the_same_source() {
        for injected in [false, true] {
            assert_eq!(
                click_action(DesktopHit::Icon, true, injected, false),
                ClickAction::WaitForIcon
            );
            assert!(same_system_pair(click(injected), click(injected)));
            assert!(!same_system_pair(click(injected), click(!injected)));
        }
    }

    #[test]
    fn double_click_uses_system_bounds_and_handles_tick_wraparound() {
        assert!(same_pair((10, 10, u32::MAX - 5), (11, 11, 4), 500, 4, 4));
        assert!(!same_pair((10, 10, 1), (10, 10, 502), 500, 4, 4));
        assert!(!same_pair((10, 10, 1), (13, 10, 2), 500, 4, 4));
    }

    #[test]
    fn desktop_double_click_accepts_its_own_layer_change_but_rejects_other_scenes() {
        let mut first = BlankClick {
            click: click(false),
            scene_after: 4,
            collapsed: false,
        };
        assert!(first.matches_scene(3, 4));
        assert!(first.matches_scene(4, 4));
        assert!(!first.matches_scene(3, 7));
        assert!(!first.matches_scene(7, 4));
        first.click.scene = 4;
        assert!(first.matches_scene(4, 4));
    }
}
