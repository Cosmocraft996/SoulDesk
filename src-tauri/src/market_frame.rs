//! WebView2 初始化期间，从宿主内存持续绘制可见的行情卡片。
use crate::{
    alerts::{MarketKey, PriceKind},
    desktop_native,
    market_history::ViewRequest,
    store::AppResult,
    Core,
};
use std::{
    cell::{Cell, RefCell},
    collections::HashMap,
    ptr::{null, null_mut},
    rc::Rc,
    sync::{
        atomic::{AtomicBool, AtomicUsize, Ordering},
        mpsc, Arc, OnceLock,
    },
    time::{Duration, Instant},
};
use tauri::{AppHandle, Manager};
use windows_sys::Win32::{
    Foundation::{HWND, LPARAM, LRESULT, POINT, RECT, SIZE, WPARAM},
    Graphics::Gdi::*,
    System::LibraryLoader::GetModuleHandleW,
    UI::{
        HiDpi::GetDpiForWindow,
        Input::KeyboardAndMouse::{GetCapture, ReleaseCapture, SetCapture},
        WindowsAndMessaging::*,
    },
};

const CLASS: &[u16] = &[
    83, 111, 117, 108, 68, 101, 115, 107, 77, 97, 114, 107, 101, 116, 70, 114, 97, 109, 101, 0,
];
const INPUT_CLASS: windows_sys::core::PCWSTR = windows_sys::w!("SoulDeskMarketInput");
const EXPIRE_TIMER: usize = 1;
const REFRESH_TIMER: usize = 2;
const RAISE_CARD: u32 = WM_APP + 1;
const CLOSE_CARD: u32 = WM_APP + 2;
const FIRST_QUOTE: u32 = WM_APP + 3;
const ATTACH_PANEL: u32 = WM_APP + 4;
static NEXT_CARD: AtomicUsize = AtomicUsize::new(0);
static ACTIVE_THREADS: AtomicUsize = AtomicUsize::new(0);

#[derive(PartialEq)]
struct Row {
    name: String,
    price: String,
    fresh: bool,
    minute: u64,
    step: u64,
    points: Vec<(u64, f64)>,
}

#[derive(PartialEq)]
struct WatchContent {
    title: String,
    grid: bool,
    hours: u64,
    cached: bool,
    rows: Vec<Row>,
}

#[derive(PartialEq)]
struct DetailContent {
    title: String,
    price: String,
    quote_state: &'static str,
    fresh: bool,
    cached: bool,
    candles: Vec<(u64, [f64; 4])>,
}

#[derive(PartialEq)]
enum Content {
    Watch(WatchContent),
    Detail(DetailContent),
}

enum FramePlan {
    Watch(CardPlan),
    Detail(ViewRequest),
}

thread_local! {
    static CARDS: RefCell<HashMap<usize, Rc<Card>>> = RefCell::default();
}

struct Card {
    app: AppHandle,
    label: String,
    instance: String,
    generation: usize,
    closing: Arc<AtomicBool>,
    desktop_child: bool,
    owner: HWND,
    panel_view: Option<String>,
    rect: Cell<RECT>,
    plan: FramePlan,
    previous: RefCell<Content>,
    input: Cell<HWND>,
    regions: RefCell<Vec<ChartRegion>>,
    pressed: Cell<Option<usize>>,
    activated: Cell<bool>,
    first_quote: Cell<Option<tauri::async_runtime::JoinHandle<()>>>,
}

struct ChartRegion {
    row: usize,
    bounds: RECT,
}

impl Card {
    fn wait_for_first_quote(&self, hwnd: HWND) {
        if self
            .app
            .state::<Core>()
            .integration
            .as_ref()
            .is_some_and(crate::integration::Config::market_native_poll_first_quote)
        {
            return;
        }
        let keys: Vec<MarketKey> = match (&self.plan, &*self.previous.borrow()) {
            (FramePlan::Watch(plan), Content::Watch(content)) => {
                let rect = self.rect.get();
                let (_, _, visible) =
                    content.row_layout(rect.right - rect.left, rect.bottom - rect.top, unsafe {
                        GetDpiForWindow(hwnd)
                    });
                if content.rows.iter().take(visible).any(|row| row.fresh) {
                    return;
                }
                plan.trends
                    .iter()
                    .take(visible)
                    .map(|(_, request)| request.key.clone())
                    .collect()
            }
            (FramePlan::Detail(request), Content::Detail(content)) if !content.fresh => {
                vec![request.key.clone()]
            }
            _ => return,
        };
        if keys.is_empty() {
            return;
        }
        let watch_spot = keys.iter().any(|key| key.market == "spot");
        let watch_perpetual = keys.iter().any(|key| key.market == "usd_m");
        let app = self.app.clone();
        let hwnd = hwnd as usize;
        let generation = self.generation;
        self.first_quote
            .set(Some(tauri::async_runtime::spawn(async move {
                let core = app.state::<Core>();
                let business = &core.business;
                let mut spot = business.spot.view_updates.subscribe();
                let mut perpetual = business.feed.view_updates.subscribe();
                loop {
                    // 先订阅再检查，首帧采样与订阅之间到达的报价也能唤醒窗口。
                    if keys.iter().any(|key| {
                        business
                            .feed_for(&key.market)
                            .frame_quote(key)
                            .is_ok_and(|(_, quote)| quote.is_some_and(|(_, _, fresh)| fresh))
                    }) {
                        unsafe { PostMessageW(hwnd as HWND, FIRST_QUOTE, generation, 0) };
                        return;
                    }
                    let changed = tokio::select! {
                        change = spot.changed(), if watch_spot => change,
                        change = perpetual.changed(), if watch_perpetual => change,
                        else => return,
                    };
                    if changed.is_err() {
                        return;
                    }
                }
            })));
    }

    fn refresh(&self, hwnd: HWND) {
        let Ok(mut previous) = self.previous.try_borrow_mut() else {
            return;
        };
        let Ok(next) = self.plan.sample(&self.app.state::<Core>()) else {
            return;
        };
        if self.closing.load(Ordering::Acquire) {
            return;
        }
        let prior_rect = self.rect.get();
        let rect = if self.owner.is_null() {
            prior_rect
        } else if let Some(rect) = detail_bounds(self.owner) {
            rect
        } else {
            unsafe { DestroyWindow(hwnd) };
            return;
        };
        let size = |rect: RECT| (rect.right - rect.left, rect.bottom - rect.top);
        let changed_size = size(rect) != size(prior_rect);
        if !self.owner.is_null()
            && (changed_size || (rect.left, rect.top) != (prior_rect.left, prior_rect.top))
        {
            unsafe {
                SetWindowPos(
                    hwnd,
                    null_mut(),
                    rect.left,
                    rect.top,
                    0,
                    0,
                    SWP_NOACTIVATE | SWP_NOZORDER | SWP_NOSIZE,
                );
            }
            self.rect.set(rect);
        }
        if !changed_size && next == *previous {
            return;
        }
        if let Ok((quotes, charts)) = submit_frame(
            hwnd,
            rect.right - rect.left,
            rect.bottom - rect.top,
            &next,
            None,
        ) {
            *previous = next;
            self.observe(hwnd, quotes, charts, true);
        }
    }

    fn observe(&self, hwnd: HWND, quotes: usize, charts: usize, refresh: bool) {
        crate::integration::observe_native_market_frame(
            &self.app,
            &self.label,
            &self.instance,
            hwnd as usize,
            quotes,
            charts,
            Instant::now(),
            refresh,
        );
    }

    fn hit_chart(&self, point: POINT) -> Option<usize> {
        self.regions
            .borrow()
            .iter()
            .find(|region| {
                let b = region.bounds;
                point.x >= b.left && point.x < b.right && point.y >= b.top && point.y < b.bottom
            })
            .map(|region| region.row)
    }

    fn activate(&self, row: usize) {
        let FramePlan::Watch(plan) = &self.plan else {
            return;
        };
        if self.closing.load(Ordering::Acquire) || self.activated.replace(true) {
            return;
        }
        let key = plan.trends[row].1.key.clone();
        let label = self.label.clone();
        let panel_view = self.panel_view.clone();
        let instance = self.instance.clone();
        let input = self.input.get();
        crate::integration::observe_native_chart_click(&self.app, input as usize, &key);
        let early = crate::windows::market_preview_chart_allowed(
            &self.app,
            &label,
            panel_view.as_deref(),
            &instance,
            false,
        )
        .ok()
        .filter(|allowed| *allowed)
        .and_then(|_| Preview::start_clicked_detail(&self.app, &instance, input, key.clone()));
        crate::windows::dispatch_market_preview_chart(
            &self.app, label, panel_view, instance, key, early,
        );
    }
}

struct CardPlan {
    title: String,
    grid: bool,
    hours: u64,
    trends: Vec<(String, ViewRequest)>,
}

impl CardPlan {
    fn read(core: &Core, id: &str) -> AppResult<Self> {
        let (settings, trends) = crate::business::watchlist_trends(&core.store, id)?;
        Ok(Self {
            title: settings["title"].as_str().unwrap_or("市场观察").into(),
            grid: settings["layout"] == "grid",
            hours: settings["rangeHours"].as_u64().unwrap_or(4),
            trends,
        })
    }

    fn sample(&self, core: &Core) -> AppResult<WatchContent> {
        let mut cached = true;
        let mut rows = Vec::with_capacity(self.trends.len());
        for (name, trend) in &self.trends {
            let feed = core.business.feed_for(&trend.key.market);
            let (generation, quote) = feed.frame_quote(&trend.key)?;
            let (price, time, fresh) = quote.unwrap_or_else(|| ("—".into(), 0, false));
            let points = core.business.charts.trend_points(feed, trend, generation)?;
            cached &= generation.is_none() || points.is_empty();
            rows.push(Row {
                name: name.clone(),
                price,
                fresh,
                minute: time / 60_000,
                step: trend.step_ms(),
                points,
            });
        }
        Ok(WatchContent {
            title: self.title.clone(),
            grid: self.grid,
            hours: self.hours,
            cached,
            rows,
        })
    }
}

impl WatchContent {
    fn has_trend(&self) -> bool {
        self.rows.iter().any(|row| row.points.len() >= 2)
    }

    fn row_layout(&self, width: i32, height: i32, dpi: u32) -> (i32, i32, usize) {
        let px = |n: i32| (f64::from(n) * dpi.max(96) as f64 / 96.).round() as i32;
        let columns = if self.grid && width >= px(360) { 2 } else { 1 };
        let row_height = px(if columns == 2 { 83 } else { 56 });
        let visible = ((height - px(62) + px(4)).max(0) / (row_height + px(4))) * columns;
        (columns, row_height, visible as usize)
    }
}

impl FramePlan {
    fn sample(&self, core: &Core) -> AppResult<Content> {
        match self {
            Self::Watch(plan) => plan.sample(core).map(Content::Watch),
            Self::Detail(request) => {
                let feed = core.business.feed_for(&request.key.market);
                let (generation, quote) = feed.frame_quote(&request.key)?;
                let (price, quote_state, fresh) = match quote {
                    Some((price, _, true)) => (price, "实时", true),
                    Some((price, _, false)) => (price, "上次报价", false),
                    None => ("—".into(), "等待报价", false),
                };
                let market = if request.key.market == "spot" {
                    "现货"
                } else {
                    "USDT 永续"
                };
                let source = if request.key.price_kind == PriceKind::Last {
                    "成交价"
                } else {
                    "标记价"
                };
                let candles = core
                    .business
                    .charts
                    .frame_candles(feed, request, generation)?;
                Ok(Content::Detail(DetailContent {
                    title: format!(
                        "币安 · {} · {market} · {source} · {}",
                        request.key.symbol, request.interval
                    ),
                    price,
                    quote_state,
                    fresh,
                    cached: generation.is_none(),
                    candles,
                }))
            }
        }
    }
}

fn detail_bounds(owner: HWND) -> Option<RECT> {
    let mut rect = RECT::default();
    let mut origin = POINT::default();
    unsafe {
        if GetClientRect(owner, &mut rect) == 0 || ClientToScreen(owner, &mut origin) == 0 {
            return None;
        }
    }
    (rect.right >= 180 && rect.bottom >= 130).then_some(RECT {
        left: origin.x,
        top: origin.y,
        right: origin.x + rect.right,
        bottom: origin.y + rect.bottom,
    })
}

fn detail_target(input: HWND) -> Option<RECT> {
    let mut monitor = MONITORINFO {
        cbSize: std::mem::size_of::<MONITORINFO>() as u32,
        ..Default::default()
    };
    let dpi = unsafe { GetDpiForWindow(input) };
    unsafe {
        let display = MonitorFromWindow(input, MONITOR_DEFAULTTONEAREST);
        if dpi == 0 || GetMonitorInfoW(display, &mut monitor) == 0 {
            return None;
        }
    }
    let work = monitor.rcWork;
    let scale = |value: i32| (value * dpi as i32 + 48) / 96;
    // 留出标题栏和边框的空间，使正式客户区在同一个显示器内接管。
    let width = scale(1120).min(work.right - work.left - scale(48));
    let height = scale(760).min(work.bottom - work.top - scale(96));
    if width < scale(180) || height < scale(130) {
        return None;
    }
    let left = work.left + (work.right - work.left - width) / 2;
    let top = work.top + (work.bottom - work.top - height) / 2;
    Some(RECT {
        left,
        top,
        right: left + width,
        bottom: top + height,
    })
}

fn place_detail_owner(owner: HWND, target: RECT) {
    // 移至不同缩放的屏幕后，用实际非客户区尺寸再核对一次。
    for _ in 0..2 {
        let Some(current) = detail_bounds(owner) else {
            return;
        };
        if rect_eq(current, target) {
            return;
        }
        let mut outer = RECT::default();
        unsafe {
            if GetWindowRect(owner, &mut outer) == 0 {
                return;
            }
            let left = outer.left + target.left - current.left;
            let top = outer.top + target.top - current.top;
            let width = outer.right - outer.left + (target.right - target.left)
                - (current.right - current.left);
            let height = outer.bottom - outer.top + (target.bottom - target.top)
                - (current.bottom - current.top);
            if SetWindowPos(
                owner,
                null_mut(),
                left,
                top,
                width,
                height,
                SWP_NOACTIVATE | SWP_NOZORDER,
            ) == 0
            {
                return;
            }
        }
    }
}

fn rect_eq(a: RECT, b: RECT) -> bool {
    (a.left, a.top, a.right, a.bottom) == (b.left, b.top, b.right, b.bottom)
}

fn card(hwnd: HWND) -> Option<Rc<Card>> {
    CARDS.with(|cards| cards.borrow().get(&(hwnd as usize)).cloned())
}

unsafe extern "system" fn proc(h: HWND, message: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    unsafe {
        match message {
            WM_NCHITTEST => return HTTRANSPARENT as LRESULT,
            WM_MOUSEACTIVATE => return MA_NOACTIVATE as LRESULT,
            WM_TIMER | FIRST_QUOTE
                if message == FIRST_QUOTE || wp == EXPIRE_TIMER || wp == REFRESH_TIMER =>
            {
                if let Some(card) =
                    card(h).filter(|card| message != FIRST_QUOTE || card.generation == wp)
                {
                    if (message == WM_TIMER && wp == EXPIRE_TIMER)
                        || card.closing.load(Ordering::Acquire)
                        || (!card.owner.is_null()
                            && (IsWindowVisible(card.owner) == 0 || IsIconic(card.owner) != 0))
                    {
                        DestroyWindow(h);
                    } else {
                        card.refresh(h);
                    }
                }
                return 0;
            }
            ATTACH_PANEL => {
                let panel = lp as HWND;
                let Some(card) = card(h).filter(|card| {
                    card.label == "panel"
                        && card.generation == wp
                        && !card.closing.load(Ordering::Acquire)
                }) else {
                    return 0;
                };
                // 两个窗口都只在隐藏的侧栏内显示，随父窗口一起移动和裁剪。
                if !desktop_native::owned_alive(panel as usize)
                    || IsWindowVisible(panel) != 0
                    || !GetParent(h).is_null()
                    || desktop_native::place_market_frame(h, card.rect.get(), false, Some(panel))
                        .is_err()
                {
                    return 0;
                }
                attach_chart_input(h, &card, Some(panel));
                return 1;
            }
            RAISE_CARD => {
                if let Some(card) = card(h).filter(|card| {
                    card.owner.is_null()
                        && card.generation == wp
                        && !card.closing.load(Ordering::Acquire)
                }) {
                    let order = if card.desktop_child {
                        HWND_TOP
                    } else {
                        HWND_TOPMOST
                    };
                    for window in [h, card.input.get()] {
                        if !window.is_null() {
                            SetWindowPos(
                                window,
                                order,
                                0,
                                0,
                                0,
                                0,
                                SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE,
                            );
                        }
                    }
                }
                return 0;
            }
            CLOSE_CARD => {
                if card(h).is_some_and(|card| card.generation == wp) {
                    DestroyWindow(h);
                }
                return 0;
            }
            WM_NCDESTROY => {
                let removed = CARDS.with(|cards| cards.borrow_mut().remove(&(h as usize)));
                if let Some(card) = removed {
                    if let Some(waiting) = card.first_quote.take() {
                        waiting.abort();
                    }
                    let input = card.input.get();
                    if !input.is_null() {
                        DestroyWindow(input);
                    }
                    if card.owner.is_null() && CARDS.with(|cards| cards.borrow().is_empty()) {
                        PostQuitMessage(0);
                    }
                }
            }
            _ => (),
        }
        DefWindowProcW(h, message, wp, lp)
    }
}

unsafe extern "system" fn input_proc(h: HWND, message: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    unsafe {
        if message == WM_MOUSEACTIVATE {
            return MA_NOACTIVATE as LRESULT;
        }
        if matches!(
            message,
            WM_LBUTTONDOWN | WM_MOUSEMOVE | WM_LBUTTONUP | WM_CANCELMODE | WM_CAPTURECHANGED
        ) {
            if let Some(card) = card(GetWindowLongPtrW(h, GWLP_USERDATA) as HWND) {
                let point = POINT {
                    x: lp as i16 as i32,
                    y: (lp >> 16) as i16 as i32,
                };
                match message {
                    WM_LBUTTONDOWN if !card.closing.load(Ordering::Acquire) => {
                        card.pressed.set(card.hit_chart(point));
                        if card.pressed.get().is_some() {
                            SetCapture(h);
                        }
                    }
                    WM_MOUSEMOVE => {
                        if card
                            .pressed
                            .get()
                            .is_some_and(|row| card.hit_chart(point) != Some(row))
                        {
                            card.pressed.set(None);
                        }
                    }
                    WM_LBUTTONUP => {
                        let pressed = card.pressed.take();
                        if GetCapture() == h {
                            ReleaseCapture();
                        }
                        if let Some(row) = pressed.filter(|row| Some(*row) == card.hit_chart(point))
                        {
                            card.activate(row);
                        }
                    }
                    WM_CANCELMODE | WM_CAPTURECHANGED => card.pressed.set(None),
                    _ => (),
                }
            }
            if message != WM_CANCELMODE {
                return 0;
            }
        }
        DefWindowProcW(h, message, wp, lp)
    }
}

fn chart_input_region(regions: &[ChartRegion], input: HWND) -> bool {
    unsafe {
        let combined = CreateRectRgn(0, 0, 0, 0);
        if combined.is_null() {
            return false;
        }
        let all_regions = regions.iter().all(|region| {
            let b = region.bounds;
            let part = CreateRectRgn(b.left, b.top, b.right, b.bottom);
            if part.is_null() {
                return false;
            }
            let result = CombineRgn(combined, combined, part, RGN_OR);
            DeleteObject(part);
            result != ERROR
        });
        if all_regions && SetWindowRgn(input, combined, 0) != 0 {
            return true;
        }
        DeleteObject(combined);
        false
    }
}

fn attach_chart_input(visual: HWND, card: &Card, panel: Option<HWND>) {
    static REGISTERED: OnceLock<bool> = OnceLock::new();
    unsafe {
        let rect = card.rect.get();
        let hinstance = GetModuleHandleW(null());
        if !*REGISTERED.get_or_init(|| {
            RegisterClassW(&WNDCLASSW {
                hInstance: hinstance,
                lpszClassName: INPUT_CLASS,
                lpfnWndProc: Some(input_proc),
                hCursor: LoadCursorW(null_mut(), IDC_HAND),
                hbrBackground: GetStockObject(BLACK_BRUSH),
                ..Default::default()
            }) != 0
        }) {
            return;
        }
        let input = CreateWindowExW(
            WS_EX_NOACTIVATE | WS_EX_TOOLWINDOW | WS_EX_LAYERED | WS_EX_NOPARENTNOTIFY,
            INPUT_CLASS,
            null(),
            WS_POPUP,
            rect.left,
            rect.top,
            rect.right - rect.left,
            rect.bottom - rect.top,
            null_mut(),
            null_mut(),
            hinstance,
            null(),
        );
        if input.is_null() {
            return;
        }
        // 非零透明度接收鼠标。窗口区域以外直接透传给下层界面。
        if card.closing.load(Ordering::Acquire)
            || SetLayeredWindowAttributes(input, 0, 1, LWA_ALPHA) == 0
            || !chart_input_region(&card.regions.borrow(), input)
        {
            DestroyWindow(input);
            return;
        }
        SetWindowLongPtrW(input, GWLP_USERDATA, visual as isize);
        card.input.set(input);
        if desktop_native::place_market_frame(input, rect, card.desktop_child, panel).is_err() {
            card.input.set(null_mut());
            DestroyWindow(input);
            return;
        }
        let b = card.regions.borrow()[0].bounds;
        crate::integration::observe_native_chart_target(
            &card.app,
            &card.label,
            &card.instance,
            visual as usize,
            input as usize,
            POINT {
                x: (b.left + b.right) / 2,
                y: (b.top + b.bottom) / 2,
            },
        );
    }
}

const fn rgb(r: u32, g: u32, b: u32) -> u32 {
    r | g << 8 | b << 16
}

unsafe fn fill(dc: HDC, rect: RECT, color: u32) {
    unsafe {
        let brush = CreateSolidBrush(color);
        if !brush.is_null() {
            FillRect(dc, &rect, brush);
            DeleteObject(brush);
        }
    }
}

unsafe fn label(dc: HDC, rect: RECT, value: &str, color: u32, right: bool) {
    let value: Vec<u16> = value.encode_utf16().collect();
    let mut rect = rect;
    unsafe {
        SetTextColor(dc, color);
        DrawTextW(
            dc,
            value.as_ptr(),
            value.len() as i32,
            &mut rect,
            DT_SINGLELINE
                | DT_VCENTER
                | DT_NOPREFIX
                | DT_END_ELLIPSIS
                | if right { DT_RIGHT } else { 0 },
        );
    }
}

unsafe fn sparkline(dc: HDC, rect: RECT, row: &Row, pen_width: i32) -> bool {
    let Some((first, _)) = row.points.first() else {
        return false;
    };
    let Some((last, _)) = row.points.last() else {
        return false;
    };
    let span = last.saturating_sub(*first);
    if span == 0 || rect.right <= rect.left {
        return false;
    }
    let lo = row
        .points
        .iter()
        .map(|(_, price)| *price)
        .fold(f64::INFINITY, f64::min);
    let hi = row
        .points
        .iter()
        .map(|(_, price)| *price)
        .fold(f64::NEG_INFINITY, f64::max);
    let pen = unsafe { CreatePen(PS_SOLID, pen_width, rgb(111, 180, 247)) };
    if pen.is_null() {
        return false;
    }
    unsafe {
        let old = SelectObject(dc, pen);
        let mut previous = None;
        let mut drawn = false;
        for &(time, price) in &row.points {
            let x = rect.left
                + (((time - first) as f64 / span as f64) * f64::from(rect.right - rect.left))
                    as i32;
            let y = if hi == lo {
                (rect.top + rect.bottom) / 2
            } else {
                rect.bottom
                    - (((price - lo) / (hi - lo)) * f64::from(rect.bottom - rect.top)) as i32
            };
            if previous.is_some_and(|last| time - last == row.step) {
                drawn |= LineTo(dc, x, y) != 0;
            } else {
                MoveToEx(dc, x, y, null_mut());
            }
            previous = Some(time);
        }
        SelectObject(dc, old);
        DeleteObject(pen);
        drawn
    }
}

unsafe fn draw_watch(
    dc: HDC,
    bounds: RECT,
    dpi: u32,
    content: &WatchContent,
    mut regions: Option<&mut Vec<ChartRegion>>,
) -> (usize, usize) {
    unsafe {
        let scale = dpi.max(96) as f64 / 96.;
        let px = |n: i32| (f64::from(n) * scale).round() as i32;
        let rect = |left, top, right, bottom| RECT {
            left,
            top,
            right,
            bottom,
        };
        let fg = rgb(231, 240, 251);
        let dim = rgb(144, 166, 192);
        let bg = rgb(22, 32, 48);
        fill(dc, bounds, bg);
        SetBkMode(dc, TRANSPARENT as i32);
        let font = CreateFontW(
            -px(14),
            0,
            0,
            0,
            FW_NORMAL as i32,
            0,
            0,
            0,
            DEFAULT_CHARSET as u32,
            OUT_DEFAULT_PRECIS as u32,
            CLIP_DEFAULT_PRECIS as u32,
            CLEARTYPE_QUALITY as u32,
            DEFAULT_PITCH as u32,
            null(),
        );
        let old_font = if font.is_null() {
            null_mut()
        } else {
            SelectObject(dc, font)
        };
        let pad = px(12);
        label(
            dc,
            rect(pad, px(8), bounds.right - pad, px(36)),
            &format!("币安  ·  {}", content.title),
            fg,
            false,
        );
        label(
            dc,
            rect(pad, px(36), bounds.right - pad, px(58)),
            &format!(
                "{} 小时走势{}",
                content.hours,
                if content.cached { " · 缓存" } else { "" }
            ),
            dim,
            false,
        );
        let (columns, row_h, visible) = content.row_layout(bounds.right, bounds.bottom, dpi);
        let row_w = (bounds.right - pad * (columns + 1)) / columns;
        let mut shown = (0, 0);
        for (index, row) in content.rows.iter().take(visible).enumerate() {
            let position = index as i32;
            let top = px(62) + (position / columns) * (row_h + px(4));
            let left = pad + (position % columns) * (row_w + pad);
            let right = left + row_w;
            fill(dc, rect(left, top, right, top + row_h), rgb(30, 44, 65));
            let inner = px(8);
            let mid = left + row_w / 2;
            label(
                dc,
                rect(left + inner, top + px(2), mid, top + px(24)),
                &row.name,
                fg,
                false,
            );
            label(
                dc,
                rect(mid, top + px(2), right - inner, top + px(24)),
                &row.price,
                if row.fresh { fg } else { dim },
                true,
            );
            let trend_bounds = rect(
                left + inner,
                top + px(30),
                right - px(94),
                top + row_h - inner,
            );
            let drawn = sparkline(dc, trend_bounds, row, px(1));
            if let Some(regions) = regions.as_deref_mut().filter(|_| drawn) {
                regions.push(ChartRegion {
                    row: index,
                    bounds: trend_bounds,
                });
            }
            shown.0 += usize::from(row.fresh);
            shown.1 += usize::from(drawn);
            let freshness = if row.fresh {
                String::new()
            } else if row.minute > 0 {
                format!(
                    "上次 {:02}:{:02} UTC",
                    row.minute / 60 % 24,
                    row.minute % 60
                )
            } else {
                "等待实时价格".into()
            };
            if !freshness.is_empty() {
                label(
                    dc,
                    rect(
                        right - px(146),
                        top + px(25),
                        right - inner,
                        top + row_h - inner,
                    ),
                    &freshness,
                    dim,
                    true,
                );
            }
        }
        if !old_font.is_null() {
            SelectObject(dc, old_font);
        }
        if !font.is_null() {
            DeleteObject(font);
        }
        shown
    }
}

unsafe fn draw_detail(dc: HDC, bounds: RECT, dpi: u32, chart: &DetailContent) -> (usize, usize) {
    let px = |value: i32| (f64::from(value) * f64::from(dpi.max(96)) / 96.).round() as i32;
    let plot = RECT {
        left: px(22),
        top: px(64),
        right: bounds.right - px(104),
        bottom: bounds.bottom - px(28),
    };
    unsafe {
        let fg = rgb(231, 240, 251);
        let dim = rgb(144, 166, 192);
        fill(dc, bounds, rgb(22, 32, 48));
        SetBkMode(dc, TRANSPARENT as i32);
        let font = CreateFontW(
            -px(15),
            0,
            0,
            0,
            FW_NORMAL as i32,
            0,
            0,
            0,
            DEFAULT_CHARSET as u32,
            OUT_DEFAULT_PRECIS as u32,
            CLIP_DEFAULT_PRECIS as u32,
            CLEARTYPE_QUALITY as u32,
            DEFAULT_PITCH as u32,
            null(),
        );
        let old_font = if font.is_null() {
            null_mut()
        } else {
            SelectObject(dc, font)
        };
        label(
            dc,
            RECT {
                left: px(20),
                top: px(12),
                right: bounds.right - px(140),
                bottom: px(43),
            },
            &chart.title,
            fg,
            false,
        );
        label(
            dc,
            RECT {
                left: bounds.right / 2,
                top: px(12),
                right: bounds.right - px(18),
                bottom: px(43),
            },
            &format!("{}  {}", chart.quote_state, chart.price),
            if chart.fresh { fg } else { dim },
            true,
        );
        let charts = if chart.candles.len() >= 2 {
            draw_detail_plot(dc, bounds, plot, dpi, chart, dim)
        } else {
            // 缺少当前周期的历史时只显示报价，不把其他周期或占位图算作 K 线。
            label(dc, plot, "正在加载 K 线…", dim, false);
            0
        };
        if !old_font.is_null() {
            SelectObject(dc, old_font);
        }
        if !font.is_null() {
            DeleteObject(font);
        }
        (usize::from(chart.fresh), charts)
    }
}

unsafe fn draw_detail_plot(
    dc: HDC,
    bounds: RECT,
    plot: RECT,
    dpi: u32,
    chart: &DetailContent,
    dim: u32,
) -> usize {
    let px = |value: i32| (f64::from(value) * f64::from(dpi.max(96)) / 96.).round() as i32;
    let Some((first, _)) = chart.candles.first() else {
        return 0;
    };
    let Some((last, _)) = chart.candles.last().filter(|(last, _)| last > first) else {
        return 0;
    };
    if plot.right <= plot.left || plot.bottom <= plot.top {
        return 0;
    }
    let low = chart
        .candles
        .iter()
        .map(|(_, values)| values[2])
        .fold(f64::INFINITY, f64::min);
    let high = chart
        .candles
        .iter()
        .map(|(_, values)| values[1])
        .fold(f64::NEG_INFINITY, f64::max);
    let spread = (high - low).max(high.abs() * 0.001);
    let (low, high) = (low - spread * 0.08, high + spread * 0.08);
    if !(high > low && low.is_finite() && high.is_finite()) {
        return 0;
    }
    let y = |price: f64| {
        plot.bottom
            - ((price - low) / (high - low) * f64::from(plot.bottom - plot.top)).round() as i32
    };
    let x = |at: u64| {
        plot.left
            + px(8)
            + ((at - first) as f64 / (last - first) as f64
                * f64::from((plot.right - plot.left - px(16)).max(1)))
            .round() as i32
    };
    let width = ((plot.right - plot.left) / (chart.candles.len() as i32 * 2)).clamp(1, px(14));
    unsafe {
        if chart.cached {
            label(
                dc,
                RECT {
                    left: px(20),
                    top: px(39),
                    right: plot.right,
                    bottom: px(59),
                },
                "缓存 K 线",
                dim,
                false,
            );
        }
        for step in 0..=4 {
            let value = low + (high - low) * f64::from(step) / 4.;
            let tick = if value.abs() >= 0.00001 {
                format!("{value:.5}")
            } else {
                format!("{value:.3e}")
            };
            let row = y(value);
            fill(
                dc,
                RECT {
                    left: plot.left,
                    top: row,
                    right: plot.right,
                    bottom: row + 1,
                },
                rgb(50, 65, 85),
            );
            label(
                dc,
                RECT {
                    left: plot.right + px(8),
                    top: row - px(10),
                    right: bounds.right - px(6),
                    bottom: row + px(10),
                },
                &tick,
                dim,
                false,
            );
        }
        for &(at, [open, high, low, close]) in &chart.candles {
            let x = x(at);
            let color = if close >= open {
                rgb(101, 217, 178)
            } else {
                rgb(249, 143, 137)
            };
            let (open, close) = (y(open), y(close));
            fill(
                dc,
                RECT {
                    left: x,
                    top: y(high),
                    right: x + 1,
                    bottom: y(low) + 1,
                },
                color,
            );
            fill(
                dc,
                RECT {
                    left: x - width / 2,
                    top: open.min(close),
                    right: x - width / 2 + width,
                    bottom: open.max(close) + 1,
                },
                color,
            );
        }
    }
    1
}

fn submit_frame(
    hwnd: HWND,
    width: i32,
    height: i32,
    content: &Content,
    regions: Option<&mut Vec<ChartRegion>>,
) -> AppResult<(usize, usize)> {
    // 一次提交完整位图，由系统负责合成和透传鼠标，收起后不保留位图。
    unsafe {
        let screen = GetDC(null_mut());
        if screen.is_null() {
            return Err("无法取得行情首帧显示设备".into());
        }
        let dc = CreateCompatibleDC(screen);
        let bitmap = CreateCompatibleBitmap(screen, width, height);
        let result = if dc.is_null() || bitmap.is_null() {
            Err("无法分配行情首帧位图".into())
        } else {
            let previous = SelectObject(dc, bitmap);
            let bounds = RECT {
                left: 0,
                top: 0,
                right: width,
                bottom: height,
            };
            let first_frame = regions.is_some();
            let dpi = GetDpiForWindow(hwnd);
            let shown = match content {
                Content::Watch(content) => draw_watch(dc, bounds, dpi, content, regions),
                Content::Detail(content) => draw_detail(dc, bounds, dpi, content),
            };
            let detail_quote = matches!(content, Content::Detail(detail) if detail.candles.len() < 2)
                && shown.0 == 1;
            let result = if first_frame && shown.1 == 0 && !detail_quote {
                Err(format!("行情首帧可见区域 {width}×{height} 无可绘制走势"))
            } else if UpdateLayeredWindow(
                hwnd,
                screen,
                null(),
                &SIZE {
                    cx: width,
                    cy: height,
                },
                dc,
                &POINT { x: 0, y: 0 },
                0,
                null(),
                ULW_OPAQUE,
            ) == 0
            {
                Err(format!(
                    "无法提交行情首帧：{}",
                    std::io::Error::last_os_error()
                ))
            } else {
                Ok(shown)
            };
            SelectObject(dc, previous);
            result
        };
        if !bitmap.is_null() {
            DeleteObject(bitmap);
        }
        if !dc.is_null() {
            DeleteDC(dc);
        }
        ReleaseDC(null_mut(), screen);
        result
    }
}

fn create(card: Card) -> AppResult<Preview> {
    static REGISTERED: OnceLock<bool> = OnceLock::new();
    let rect = card.rect.get();
    let hinstance = unsafe { GetModuleHandleW(null()) };
    if !*REGISTERED.get_or_init(|| unsafe {
        RegisterClassW(&WNDCLASSW {
            hInstance: hinstance,
            lpszClassName: CLASS.as_ptr(),
            lpfnWndProc: Some(proc),
            ..Default::default()
        }) != 0
    }) {
        return Err("无法注册行情首帧窗口".into());
    }
    let hwnd = unsafe {
        CreateWindowExW(
            WS_EX_NOACTIVATE
                | WS_EX_TOOLWINDOW
                | WS_EX_LAYERED
                | WS_EX_TRANSPARENT
                | WS_EX_NOPARENTNOTIFY,
            CLASS.as_ptr(),
            null(),
            WS_POPUP,
            rect.left,
            rect.top,
            rect.right - rect.left,
            rect.bottom - rect.top,
            card.owner,
            null_mut(),
            hinstance,
            null(),
        )
    };
    if hwnd.is_null() {
        return Err("无法创建行情首帧窗口".into());
    }
    let shown = submit_frame(
        hwnd,
        rect.right - rect.left,
        rect.bottom - rect.top,
        &card.previous.borrow(),
        Some(&mut card.regions.borrow_mut()),
    );
    let result = shown.and_then(|(quotes, charts)| {
        if !card.owner.is_null() {
            unsafe {
                let mut actual = RECT::default();
                if GetWindow(hwnd, GW_OWNER) != card.owner
                    || GetWindowRect(hwnd, &mut actual) == 0
                    || !rect_eq(actual, rect)
                {
                    return Err("详情首帧与窗口客户区不匹配".into());
                }
                ShowWindow(card.owner, SW_SHOWNOACTIVATE);
                ShowWindow(hwnd, SW_SHOWNOACTIVATE);
            }
        } else if matches!(&card.plan, FramePlan::Detail(_)) {
            if unsafe {
                SetWindowPos(
                    hwnd,
                    HWND_TOP,
                    0,
                    0,
                    0,
                    0,
                    SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE | SWP_SHOWWINDOW,
                )
            } == 0
            {
                return Err("无法显示先行详情 K 线".into());
            }
        } else if card.label != "panel" {
            desktop_native::place_market_frame(hwnd, rect, card.desktop_child, None)?;
        }
        // 侧栏建窗期间只预绘和刷新，不显示独立浮窗，也不创建点击区域。
        if card.label != "panel" && unsafe { IsWindowVisible(hwnd) } == 0 {
            return Err("行情首帧窗口未显示".into());
        }
        // 定时器和销毁都由创建该窗口的线程处理。
        if unsafe { SetTimer(hwnd, EXPIRE_TIMER, 4_000, None) } == 0
            || unsafe { SetTimer(hwnd, REFRESH_TIMER, 160, None) } == 0
        {
            return Err("无法设置原生行情刷新或回收时间".into());
        }
        let preview = Preview {
            hwnd: hwnd as usize,
            generation: card.generation,
            closing: card.closing.clone(),
        };
        let card = Rc::new(card);
        CARDS.with(|cards| cards.borrow_mut().insert(hwnd as usize, card.clone()));
        card.observe(hwnd, quotes, charts, false);
        if quotes == 0 {
            card.wait_for_first_quote(hwnd);
        }
        Ok(preview)
    });
    if result.is_err() {
        unsafe {
            DestroyWindow(hwnd);
        }
    }
    result
}

struct ActiveThread;

impl ActiveThread {
    fn new() -> Self {
        ACTIVE_THREADS.fetch_add(1, Ordering::Relaxed);
        Self
    }
}

impl Drop for ActiveThread {
    fn drop(&mut self) {
        ACTIVE_THREADS.fetch_sub(1, Ordering::Relaxed);
    }
}

pub(crate) fn active_threads() -> usize {
    ACTIVE_THREADS.load(Ordering::Relaxed)
}

fn pump() {
    if CARDS.with(|cards| cards.borrow().is_empty()) {
        return;
    }
    unsafe {
        let mut message = MSG::default();
        while GetMessageW(&mut message, null_mut(), 0, 0) > 0 {
            DispatchMessageW(&message);
        }
        // 退出消息循环时兜底清理仍在本线程的窗口。
        let left = CARDS.with(|cards| cards.borrow().keys().copied().collect::<Vec<_>>());
        for hwnd in left {
            DestroyWindow(hwnd as HWND);
        }
    }
}

pub(crate) struct Preview {
    hwnd: usize,
    generation: usize,
    closing: Arc<AtomicBool>,
}

pub(crate) struct EarlyDetail {
    target: RECT,
    pub(crate) request: ViewRequest,
    _preview: Preview,
}

pub(crate) struct WatchTarget {
    pub(crate) label: String,
    pub(crate) instance: String,
    pub(crate) rect: RECT,
    pub(crate) desktop_child: bool,
}

impl Preview {
    fn start_clicked_detail(
        app: &AppHandle,
        id: &str,
        input: HWND,
        key: crate::alerts::MarketKey,
    ) -> Option<EarlyDetail> {
        let label = format!("detail-{id}");
        if app.get_webview_window(&label).is_some() {
            return None;
        }
        let rect = detail_target(input)?;
        let request = crate::business::prepare_market_detail(app, id, key, true)?;
        Self::draw_detail(app, &label, id, null_mut(), rect, request.clone()).map(|preview| {
            EarlyDetail {
                target: rect,
                request,
                _preview: preview,
            }
        })
    }

    pub(crate) fn start_detail(
        app: &AppHandle,
        label: &str,
        id: &str,
        owner: isize,
        request: crate::market_history::ViewRequest,
        early: Option<EarlyDetail>,
    ) -> Option<Self> {
        let owner = owner as HWND;
        if let Some(early) = early.as_ref() {
            place_detail_owner(owner, early.target);
        }
        let rect = detail_bounds(owner)?;
        let preview = Self::draw_detail(app, label, id, owner, rect, request);
        // 在新窗口已显示后才回收点击时的画面。
        drop(early);
        preview
    }

    fn draw_detail(
        app: &AppHandle,
        label: &str,
        id: &str,
        owner: HWND,
        rect: RECT,
        request: ViewRequest,
    ) -> Option<Self> {
        let plan = FramePlan::Detail(request);
        let core = app.state::<Core>();
        let Content::Detail(content) = plan.sample(&core).ok()? else {
            return None;
        };
        if content.candles.len() < 2 && !content.fresh {
            return None;
        }
        match create(Card {
            app: app.clone(),
            label: label.to_owned(),
            instance: id.to_owned(),
            generation: NEXT_CARD.fetch_add(1, Ordering::Relaxed),
            closing: Arc::default(),
            desktop_child: false,
            owner,
            panel_view: None,
            rect: Cell::new(rect),
            plan,
            previous: RefCell::new(Content::Detail(content)),
            input: Cell::new(null_mut()),
            regions: RefCell::default(),
            pressed: Cell::default(),
            activated: Cell::default(),
            first_quote: Cell::default(),
        }) {
            Ok(preview) => Some(preview),
            Err(error) => {
                let _ = core.store.log("market-frame", &format!("{label}: {error}"));
                None
            }
        }
    }

    pub(crate) fn available(app: &AppHandle, id: &str) -> bool {
        let core = app.state::<Core>();
        CardPlan::read(&core, id)
            .and_then(|plan| plan.sample(&core))
            .ok()
            .is_some_and(|content| content.has_trend())
    }

    pub(crate) fn start(
        app: &AppHandle,
        label: &str,
        id: &str,
        rect: RECT,
        desktop_child: bool,
    ) -> Option<Self> {
        Self::start_many(
            app,
            vec![WatchTarget {
                label: label.to_owned(),
                instance: id.to_owned(),
                rect,
                desktop_child,
            }],
        )
        .pop()
        .map(|(_, preview)| preview)
    }

    pub(crate) fn start_many(app: &AppHandle, targets: Vec<WatchTarget>) -> Vec<(String, Self)> {
        let core = app.state::<Core>();
        let trace = |message: &str| {
            if core
                .integration
                .as_ref()
                .is_some_and(crate::integration::Config::market_native_frame)
            {
                let _ = core.store.log("market-frame", message);
            }
        };
        let mut prepared = targets
            .into_iter()
            .filter(|target| {
                let r = target.rect;
                r.right - r.left >= 180 && r.bottom - r.top >= 110
            })
            .filter_map(|target| {
                let plan = CardPlan::read(&core, &target.instance).ok()?;
                let content = plan.sample(&core).ok()?;
                Some((target, plan, content))
            })
            .collect::<Vec<_>>();
        let missing = prepared
            .iter()
            .filter(|(_, _, content)| content.cached)
            .flat_map(|(_, plan, content)| {
                plan.trends
                    .iter()
                    .zip(&content.rows)
                    .filter_map(|((_, request), row)| {
                        (row.points.len() < 2).then(|| request.clone())
                    })
            })
            .collect::<Vec<_>>();
        if !missing.is_empty() && core.store.root.join("market-cache.sqlite").is_file() {
            // 建窗线程只短等既有本地数据，网络补齐仍由行情服务独立执行。
            let (send, receive) = mpsc::sync_channel(1);
            let handle = app.clone();
            tauri::async_runtime::spawn(async move {
                let core = handle.state::<Core>();
                let result = crate::business::prime_watchlist_from_disk(&core, missing).await;
                let _ = send.send(result);
            });
            if let Ok(Err(error)) = receive.recv_timeout(Duration::from_millis(40)) {
                trace(&error);
            }
            for (_, plan, content) in &mut prepared {
                if content.cached && content.rows.iter().any(|row| row.points.len() < 2) {
                    if let Ok(updated) = plan.sample(&core) {
                        *content = updated;
                    }
                }
            }
        }
        prepared.retain(|(_, _, content)| content.has_trend());
        if prepared.is_empty() {
            return Vec::new();
        }
        let (send, receive) = mpsc::sync_channel(1);
        let handle = app.clone();
        let panel_view = if prepared
            .iter()
            .any(|(target, _, _)| target.label == "panel")
        {
            core.visibility
                .lock()
                .ok()
                .and_then(|state| state.panel_view.as_ref().map(|view| view.id.clone()))
        } else {
            None
        };
        if let Err(error) = std::thread::Builder::new()
            .name("souldesk-market-frame".into())
            .spawn(move || {
                let _active = ActiveThread::new();
                let results = prepared
                    .into_iter()
                    .map(|(target, plan, content)| {
                        let panel_view = (target.label == "panel")
                            .then(|| panel_view.clone())
                            .flatten();
                        let result = create(Card {
                            app: handle.clone(),
                            label: target.label,
                            instance: target.instance.clone(),
                            generation: NEXT_CARD.fetch_add(1, Ordering::Relaxed),
                            closing: Arc::default(),
                            desktop_child: target.desktop_child,
                            owner: null_mut(),
                            panel_view,
                            rect: Cell::new(target.rect),
                            plan: FramePlan::Watch(plan),
                            previous: RefCell::new(Content::Watch(content)),
                            input: Cell::new(null_mut()),
                            regions: RefCell::default(),
                            pressed: Cell::default(),
                            activated: Cell::default(),
                            first_quote: Cell::default(),
                        });
                        (target.instance, result)
                    })
                    .collect::<Vec<_>>();
                let windows = results
                    .iter()
                    .filter_map(|(_, result)| result.as_ref().ok().map(|view| view.hwnd))
                    .collect::<Vec<_>>();
                // 桌面卡片可立即点击。侧栏卡片等挂到面板后再创建输入窗口。
                if send.send(results).is_ok() {
                    for hwnd in windows.into_iter().map(|handle| handle as HWND) {
                        if let Some(card) = card(hwnd).filter(|card| {
                            card.label != "panel" && !card.closing.load(Ordering::Acquire)
                        }) {
                            attach_chart_input(hwnd, &card, None);
                        }
                    }
                }
                pump();
            })
        {
            trace(&error.to_string());
            return Vec::new();
        }
        let results = match receive.recv_timeout(Duration::from_millis(250)) {
            Ok(results) => results,
            Err(error) => {
                trace(&error.to_string());
                return Vec::new();
            }
        };
        results
            .into_iter()
            .filter_map(|(id, result)| match result {
                Ok(view) => Some((id, view)),
                Err(error) => {
                    trace(&format!("{id}: {error}"));
                    None
                }
            })
            .collect()
    }

    pub(crate) fn attach_panel(&self, panel: usize) -> bool {
        // 在创建线程上完成附着再开始滑动。超时或失效时由网页直接接管。
        let mut attached = 0;
        unsafe {
            SendMessageTimeoutW(
                self.hwnd as HWND,
                ATTACH_PANEL,
                self.generation,
                panel as LPARAM,
                SMTO_ABORTIFHUNG,
                150,
                &mut attached,
            ) != 0
                && attached == 1
        }
    }

    pub(crate) fn raise(&self) {
        // 保持在新建的交互窗口之上，交接前避免露出组件的加载遮罩。
        unsafe { PostMessageW(self.hwnd as HWND, RAISE_CARD, self.generation, 0) };
    }
}

impl Drop for Preview {
    fn drop(&mut self) {
        self.closing.store(true, Ordering::Release);
        unsafe { PostMessageW(self.hwnd as HWND, CLOSE_CARD, self.generation, 0) };
    }
}
