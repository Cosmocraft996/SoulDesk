//! 常驻的侧边入口。只渲染挂件，展开和拖动仍由宿主窗口协调器处理。
use crate::{
    desktop_geometry::EdgeSide, desktop_native, panel::EdgeStyle, store::AppResult, windows, Core,
};
use std::{
    cell::RefCell,
    io::Cursor,
    ptr::{null, null_mut},
    sync::{
        atomic::{AtomicUsize, Ordering},
        mpsc, OnceLock,
    },
    time::Duration,
};
use tauri::{AppHandle, Manager};
use windows_sys::Win32::{
    Foundation::{HWND, LPARAM, LRESULT, POINT, SIZE, WPARAM},
    Graphics::Gdi::*,
    System::LibraryLoader::GetModuleHandleW,
    UI::{
        Input::KeyboardAndMouse::{TrackMouseEvent, TME_LEAVE, TRACKMOUSEEVENT},
        WindowsAndMessaging::*,
    },
};

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) struct Visual {
    pub x: i32,
    pub y: i32,
    pub width: i32,
    pub height: i32,
    pub style: EdgeStyle,
    pub side: EdgeSide,
}

struct Edge {
    app: AppHandle,
    visual: Visual,
    hovered: bool,
}

static HANDLE: AtomicUsize = AtomicUsize::new(0);
static CLASS: OnceLock<Vec<u16>> = OnceLock::new();
const WM_MOUSELEAVE: u32 = 0x02a3;
thread_local! { static EDGE: RefCell<Option<Edge>> = const { RefCell::new(None) }; }

pub(crate) fn handle() -> Option<usize> {
    let handle = HANDLE.load(Ordering::Acquire);
    (handle != 0).then_some(handle)
}

fn on_ui<T: Send + 'static>(
    app: &AppHandle,
    action: impl FnOnce() -> AppResult<T> + Send + 'static,
) -> AppResult<T> {
    let (send, receive) = mpsc::sync_channel(1);
    app.run_on_main_thread(move || {
        let _ = send.send(action());
    })
    .map_err(crate::store::err)?;
    receive
        .recv_timeout(Duration::from_secs(2))
        .map_err(crate::store::err)?
}

pub(crate) fn place(app: &AppHandle, visual: Visual, show: bool) -> AppResult<()> {
    let app_handle = app.clone();
    on_ui(app, move || {
        if let Some(raw) = handle() {
            let hwnd = raw as HWND;
            let previous = EDGE
                .with(|edge| {
                    let edge = edge.borrow();
                    edge.as_ref().map(|edge| (edge.visual, edge.hovered))
                })
                .ok_or("原生侧边入口状态已回收")?;
            if previous.0 != visual {
                if (
                    (previous.0.width, previous.0.height),
                    previous.0.style,
                    previous.0.side,
                ) == ((visual.width, visual.height), visual.style, visual.side)
                {
                    if unsafe {
                        SetWindowPos(
                            hwnd,
                            null_mut(),
                            visual.x,
                            visual.y,
                            0,
                            0,
                            SWP_NOZORDER | SWP_NOSIZE | SWP_NOACTIVATE,
                        )
                    } == 0
                    {
                        return Err(os_error("移动原生侧边入口失败"));
                    }
                } else {
                    draw(hwnd, visual, previous.1)?;
                }
                EDGE.with(|edge| {
                    if let Some(edge) = edge.borrow_mut().as_mut() {
                        edge.visual = visual;
                    }
                });
            }
            if show {
                desktop_native::sync_edge_layer(raw, true)?;
            }
            return Ok(());
        }
        create(app_handle, visual, show)
    })
}

pub(crate) fn hide(app: &AppHandle, destroy: bool) -> AppResult<()> {
    if handle().is_none() {
        return Ok(());
    }
    on_ui(app, move || {
        if let Some(raw) = handle() {
            let hwnd = raw as HWND;
            unsafe {
                KillTimer(hwnd, 1);
                if destroy {
                    if DestroyWindow(hwnd) == 0 {
                        return Err(os_error("回收原生侧边入口失败"));
                    }
                } else {
                    ShowWindow(hwnd, SW_HIDE);
                    hover(hwnd, false);
                }
            }
        }
        Ok(())
    })
}

fn os_error(message: &str) -> String {
    format!("{message}：{}", std::io::Error::last_os_error())
}

fn create(app: AppHandle, visual: Visual, show: bool) -> AppResult<()> {
    let class = CLASS.get_or_init(|| "SoulDeskDesktopEdge\0".encode_utf16().collect());
    let title: Vec<u16> = "展开组件面板 · 按住可拖动\0".encode_utf16().collect();
    let instance = unsafe { GetModuleHandleW(null()) };
    unsafe {
        RegisterClassW(&WNDCLASSW {
            hInstance: instance,
            lpszClassName: class.as_ptr(),
            lpfnWndProc: Some(window_proc),
            hCursor: LoadCursorW(null_mut(), IDC_HAND),
            ..Default::default()
        });
        let hwnd = CreateWindowExW(
            WS_EX_LAYERED | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE | WS_EX_TOPMOST,
            class.as_ptr(),
            title.as_ptr(),
            WS_POPUP,
            visual.x,
            visual.y,
            visual.width,
            visual.height,
            null_mut(),
            null_mut(),
            instance,
            null(),
        );
        if hwnd.is_null() {
            return Err(os_error("创建原生侧边入口失败"));
        }
        if let Err(error) = draw(hwnd, visual, false) {
            DestroyWindow(hwnd);
            return Err(error);
        }
        EDGE.with(|edge| {
            *edge.borrow_mut() = Some(Edge {
                app,
                visual,
                hovered: false,
            })
        });
        HANDLE.store(hwnd as usize, Ordering::Release);
        if show {
            desktop_native::sync_edge_layer(hwnd as usize, true)?;
        }
    }
    Ok(())
}

fn hover(hwnd: HWND, hovered: bool) -> bool {
    let state = EDGE.with(|cell| {
        let mut entry = cell.borrow_mut();
        let edge = entry.as_mut()?;
        if edge.hovered == hovered {
            return None;
        }
        edge.hovered = hovered;
        Some((edge.visual, edge.app.clone()))
    });
    let Some((visual, app)) = state else {
        return false;
    };
    if let Err(error) = draw(hwnd, visual, hovered) {
        app.state::<Core>().report(error);
    }
    true
}

unsafe extern "system" fn window_proc(hwnd: HWND, message: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    let app = || EDGE.with(|edge| edge.borrow().as_ref().map(|edge| edge.app.clone()));
    unsafe {
        match message {
            WM_MOUSEACTIVATE => return MA_NOACTIVATE as LRESULT,
            WM_MOUSEMOVE => {
                if hover(hwnd, true) {
                    TrackMouseEvent(&mut TRACKMOUSEEVENT {
                        cbSize: std::mem::size_of::<TRACKMOUSEEVENT>() as u32,
                        dwFlags: TME_LEAVE,
                        hwndTrack: hwnd,
                        dwHoverTime: 0,
                    });
                    SetTimer(hwnd, 1, 200, None);
                }
            }
            WM_MOUSELEAVE => {
                KillTimer(hwnd, 1);
                hover(hwnd, false);
            }
            WM_TIMER if wp == 1 => {
                KillTimer(hwnd, 1);
                if let Some(app) = app() {
                    let scene = windows::panel_scene();
                    let raw = hwnd as usize;
                    windows::dispatch(&app, move |app| {
                        windows::native_edge_input(app, raw, scene, None, true)
                    });
                }
                return 0;
            }
            WM_LBUTTONDOWN | BM_CLICK => {
                KillTimer(hwnd, 1);
                if let Some(app) = app() {
                    let press = if message == WM_LBUTTONDOWN {
                        match desktop_native::panel_edge_press() {
                            Ok(Some(press)) => Some(press),
                            Ok(None) => return 0,
                            Err(error) => {
                                app.state::<Core>().report(error);
                                return 0;
                            }
                        }
                    } else {
                        None
                    };
                    let raw = hwnd as usize;
                    let scene = windows::panel_scene();
                    windows::dispatch(&app, move |app| {
                        windows::native_edge_input(app, raw, scene, press, false)
                    });
                }
                return 0;
            }
            WM_NCDESTROY if handle() == Some(hwnd as usize) => {
                HANDLE.store(0, Ordering::Release);
                EDGE.with(|edge| {
                    edge.borrow_mut().take();
                });
            }
            _ => (),
        }
        DefWindowProcW(hwnd, message, wp, lp)
    }
}

fn artwork(style: EdgeStyle) -> Option<&'static [u8]> {
    Some(match style {
        EdgeStyle::Paw => include_bytes!("../../src/assets/panel-edge/paw.png"),
        EdgeStyle::Rocket => include_bytes!("../../src/assets/panel-edge/rocket.png"),
        EdgeStyle::Basketball => include_bytes!("../../src/assets/panel-edge/basketball.png"),
        EdgeStyle::Jordan => include_bytes!("../../src/assets/panel-edge/jordan.png"),
        EdgeStyle::Shinobu => include_bytes!("../../src/assets/panel-edge/shinobu.png"),
        _ => return None,
    })
}

fn rounded_box(x: f64, y: f64, w: f64, h: f64, radius: f64) -> f64 {
    let dx = (x.abs() - w / 2. + radius).max(0.);
    let dy = (y.abs() - h / 2. + radius).max(0.);
    dx.hypot(dy) - radius
}

fn bitmap(visual: Visual, glow: bool) -> AppResult<Vec<[u8; 4]>> {
    let Visual {
        width,
        height,
        style,
        side,
        ..
    } = visual;
    let (w, h) = style.size();
    let image = artwork(style)
        .map(|bytes| -> AppResult<_> {
            let mut reader = png::Decoder::new(Cursor::new(bytes))
                .read_info()
                .map_err(crate::store::err)?;
            let mut rgba = vec![0; reader.output_buffer_size().ok_or("挂件图像尺寸无效")?];
            let info = reader.next_frame(&mut rgba).map_err(crate::store::err)?;
            if info.color_type != png::ColorType::Rgba || info.bit_depth != png::BitDepth::Eight {
                return Err("挂件图像需要 RGBA 像素".into());
            }
            Ok((rgba, info.width as usize, info.height as usize))
        })
        .transpose()?;
    let mut pixels = Vec::with_capacity((width * height) as usize);
    for j in 0..height {
        for i in 0..width {
            let (x, y) = (
                (f64::from(i) + 0.5) * w / f64::from(width) - w / 2.,
                (f64::from(j) + 0.5) * h / f64::from(height) - h / 2.,
            );
            let (r, g, b, a) = if let Some((rgba, iw, ih)) = &image {
                let size = w.min(h);
                if x.abs() < size / 2. && y.abs() < size / 2. {
                    let xf = if style == EdgeStyle::Paw && side == EdgeSide::Left {
                        -x
                    } else {
                        x
                    };
                    let u = ((xf / size + 0.5) * *iw as f64) as usize;
                    let v = ((y / size + 0.5) * *ih as f64) as usize;
                    let rgba = &rgba[(v * *iw + u) * 4..][..4];
                    (rgba[0], rgba[1], rgba[2], rgba[3])
                } else {
                    (0, 0, 0, 1)
                }
            } else {
                let arrow_x = if side == EdgeSide::Left { x } else { -x };
                let arrow = (arrow_x + y.abs() - 2.).abs() <= 1. && y.abs() <= 5.;
                let distance = rounded_box(x, y, w, h, w.min(20.) / 2.);
                match style {
                    EdgeStyle::Glow if arrow => (138, 255, 235, 255),
                    _ if arrow => (235, 238, 242, 255),
                    EdgeStyle::Frost if distance <= 0. => {
                        let light = (95. - 70. * (y / h + 0.5)) as u8;
                        (light, light + 12, light + 23, if glow { 245 } else { 208 })
                    }
                    EdgeStyle::Glow if distance <= 0. => {
                        if distance >= -1. {
                            (83, 186, 192, 145)
                        } else {
                            (
                                16,
                                if glow { 73 } else { 44 },
                                if glow { 78 } else { 50 },
                                236,
                            )
                        }
                    }
                    EdgeStyle::Classic if glow && distance <= 0. => (56, 56, 56, 136),
                    _ => (0, 0, 0, 1),
                }
            };
            // Alpha 1 保留旧挂件的矩形命中区，背景仍接近全透明。
            let lift = if glow && image.is_some() { 22 } else { 0 };
            let alpha = a.max(1);
            let channel =
                |value: u8| (u16::from(value.saturating_add(lift)) * u16::from(a) / 255) as u8;
            pixels.push([channel(b), channel(g), channel(r), alpha]);
        }
    }
    Ok(pixels)
}

fn draw(hwnd: HWND, visual: Visual, hovered: bool) -> AppResult<()> {
    let pixels = bitmap(visual, hovered)?;
    let (width, height) = (visual.width, visual.height);
    unsafe {
        let dc = CreateCompatibleDC(null_mut());
        if dc.is_null() {
            return Err(os_error("创建侧边入口绘图设备失败"));
        }
        let mut bits = null_mut();
        let dib = CreateDIBSection(
            dc,
            &BITMAPINFO {
                bmiHeader: BITMAPINFOHEADER {
                    biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                    biWidth: width,
                    biHeight: -height,
                    biPlanes: 1,
                    biBitCount: 32,
                    ..Default::default()
                },
                ..Default::default()
            },
            DIB_RGB_COLORS,
            &mut bits,
            null_mut(),
            0,
        );
        if dib.is_null() || bits.is_null() {
            DeleteDC(dc);
            return Err(os_error("分配侧边入口位图失败"));
        }
        std::ptr::copy_nonoverlapping(pixels.as_ptr(), bits.cast::<[u8; 4]>(), pixels.len());
        let previous = SelectObject(dc, dib);
        let updated = UpdateLayeredWindow(
            hwnd,
            null_mut(),
            &POINT {
                x: visual.x,
                y: visual.y,
            },
            &SIZE {
                cx: width,
                cy: height,
            },
            dc,
            &POINT { x: 0, y: 0 },
            0,
            &BLENDFUNCTION {
                BlendOp: AC_SRC_OVER as u8,
                BlendFlags: 0,
                SourceConstantAlpha: 255,
                AlphaFormat: AC_SRC_ALPHA as u8,
            },
            ULW_ALPHA,
        );
        let result = if updated == 0 {
            Err(os_error("提交侧边入口位图失败"))
        } else {
            Ok(())
        };
        SelectObject(dc, previous);
        DeleteObject(dib);
        DeleteDC(dc);
        result
    }
}
