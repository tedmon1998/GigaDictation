mod ports;
mod processes;
mod runtime;
mod target;
pub fn run_port_helper(args: &[String]) -> Result<(), String> {
    ports::helper(args)
}
// Window callbacks enqueue commands; services run outside the UI thread.
use crate::{
    app::{Command, Controller, Effect, View},
    domain::{Phase, ProcessSuggestion, Shortcut},
    storage,
    ui::{self, paint::*},
};
use std::{
    cell::{Cell, RefCell},
    collections::VecDeque,
    mem::{size_of, zeroed},
    ptr::{null, null_mut},
    time::Instant,
};
use windows_sys::Win32::{
    Foundation::*,
    Graphics::Gdi::*,
    System::{DataExchange::*, LibraryLoader::GetModuleHandleW, Memory::*},
    UI::{Controls::*, HiDpi::*, Input::KeyboardAndMouse::*, Shell::*, WindowsAndMessaging::*},
};

const REC_KEY: i32 = 101;
const SAVE_REC: i32 = 102;
const PORT_KEY: i32 = 103;
const SAVE_PORT: i32 = 104;
const HIDE: i32 = 105;
const PORT_EDIT: i32 = 201;
const RELEASE: i32 = 202;
const PROCESS_EDIT: i32 = 203;
const STOP_PROCESS: i32 = 204;
const PROCESS_LIST: i32 = 205;
const COPY: i32 = 301;
const RETRY: i32 = 401;
const CLOSE: i32 = 402;
const SETTINGS: i32 = 501;
const PORT: i32 = 502;
const EXIT: i32 = 503;
const RECORD: i32 = 510;
const LOADING: i32 = 511;
const ABOUT: i32 = 515;
const TRAY_MSG: u32 = WM_APP + 1;
const MAIN_KIND: isize = 1;
const PORT_KIND: isize = 2;
const OVERLAY_KIND: isize = 3;
const RESULT_KIND: isize = 4;
const ERROR_KIND: isize = 5;

#[derive(Clone)]
struct Context {
    main: HWND,
    port: HWND,
    overlay: HWND,
    result: HWND,
    error: HWND,
    normal: HFONT,
    small: HFONT,
    title: HFONT,
    background: HBRUSH,
    field: HBRUSH,
    icon: HICON,
    small_icon: HICON,
    overlay_dpi: u32,
    overlay_tip: HWND,
    scale: f32,
    phase: Option<Phase>,
    started: Option<Instant>,
    loading_started: Option<Instant>,
    loading_second: Option<u64>,
    level: f32,
    anchor: Option<POINT>,
}
impl Default for Context {
    fn default() -> Self {
        Self {
            main: null_mut(),
            port: null_mut(),
            overlay: null_mut(),
            result: null_mut(),
            error: null_mut(),
            normal: null_mut(),
            small: null_mut(),
            title: null_mut(),
            background: null_mut(),
            field: null_mut(),
            icon: null_mut(),
            small_icon: null_mut(),
            overlay_dpi: 96,
            overlay_tip: null_mut(),
            scale: 1.0,
            phase: None,
            started: None,
            loading_started: None,
            loading_second: None,
            level: 0.0,
            anchor: None,
        }
    }
}
// The hook runs on the UI thread; posting wakes the message loop to dispatch Finish.
unsafe extern "system" fn dictation_keyboard(code: i32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    unsafe {
        if code >= 0 {
            let key = &*(lp as *const KBDLLHOOKSTRUCT);
            if key.vkCode == VK_RETURN as u32 && key.flags & LLKHF_INJECTED == 0 {
                let active = matches!(
                    context().phase,
                    Some(Phase::Recording | Phase::Processing | Phase::Pasting)
                );
                let held = ENTER_HELD.with(|held| held.get());
                if active || held {
                    if wp == WM_KEYDOWN as usize || wp == WM_SYSKEYDOWN as usize {
                        if !held && context().phase == Some(Phase::Recording) {
                            enqueue(Command::Finish);
                            PostMessageW(context().main, WM_NULL, 0, 0);
                        }
                        ENTER_HELD.with(|held| held.set(true));
                    } else if wp == WM_KEYUP as usize || wp == WM_SYSKEYUP as usize {
                        ENTER_HELD.with(|held| held.set(false));
                    }
                    return 1;
                }
            }
        }
        CallNextHookEx(null_mut(), code, wp, lp)
    }
}
thread_local! {
    static ENTER_HELD: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

thread_local! {
    static CONTEXT: RefCell<Context> = RefCell::new(Context::default());
    static COMMANDS: RefCell<VecDeque<Command>> = const { RefCell::new(VecDeque::new()) };
    static CURRENT: RefCell<Option<View>> = const { RefCell::new(None) };
    static SUGGESTIONS: RefCell<Vec<ProcessSuggestion>> = const { RefCell::new(Vec::new()) };
    static SUGGESTIONS_UPDATING: Cell<bool> = const { Cell::new(false) };
}
fn context() -> Context {
    CONTEXT.with(|c| c.borrow().clone())
}
fn log_command(command: &Command, phase: Phase) {
    use std::io::Write;
    let event = match command {
        Command::Failed { message, .. } => format!("failed: {message}"),
        Command::PasteFailed { reason, .. } => format!("paste_failed: {reason}"),
        Command::Finish => "finish_requested".into(),
        Command::Progress(message) if message.starts_with("Обработка отстаёт.") => {
            "backpressure_finish".into()
        }
        Command::Toggle => "toggle".into(),
        Command::Cancel => "cancel".into(),
        Command::RecordingStarted(_) => "recording_started".into(),
        Command::AudioFinished => "audio_finished".into(),
        Command::Recognized(_) => "recognition_finished".into(),
        Command::Loaded(device) => format!("models_ready: {device}"),
        Command::Reload => "models_reload".into(),
        _ => return,
    };
    let dir = storage::data_dir();
    let _ = std::fs::create_dir_all(&dir);
    if let Ok(mut log) = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(dir.join("app.log"))
    {
        let seconds = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .as_secs();
        let _ = writeln!(log, "unix={seconds} phase={phase:?} {event}");
    }
}

fn enqueue(command: Command) {
    COMMANDS.with(|q| q.borrow_mut().push_back(command));
}
fn scaled(n: i32) -> i32 {
    (n as f32 * context().scale).round() as i32
}

fn overlay_scaled(n: i32) -> i32 {
    (n as f32 * ui::surface::PanelLayout::at_dpi(context().overlay_dpi).scale()).round() as i32
}

// Match the reference layout directly at this narrow Win32 construction boundary.
#[allow(clippy::too_many_arguments)]
unsafe fn label(
    parent: HWND,
    id: i32,
    value: &str,
    x: i32,
    y: i32,
    w: i32,
    h: i32,
    small: bool,
) -> HWND {
    unsafe {
        let control = CreateWindowExW(
            0,
            wide("STATIC").as_ptr(),
            wide(value).as_ptr(),
            WS_CHILD | WS_VISIBLE | 0x0080, // SS_NOPREFIX
            scaled(x),
            scaled(y),
            scaled(w),
            scaled(h),
            parent,
            id as usize as _,
            GetModuleHandleW(null()),
            null(),
        );
        SendMessageW(
            control,
            WM_SETFONT,
            if small {
                context().small
            } else {
                context().normal
            } as usize,
            0,
        );
        control
    }
}
unsafe fn button(parent: HWND, id: i32, value: &str, x: i32, y: i32, w: i32, h: i32) -> HWND {
    unsafe {
        let child = CreateWindowExW(
            0,
            wide("BUTTON").as_ptr(),
            wide(value).as_ptr(),
            WS_CHILD | WS_VISIBLE | WS_TABSTOP | BS_OWNERDRAW as u32,
            scaled(x),
            scaled(y),
            scaled(w),
            scaled(h),
            parent,
            id as usize as _,
            GetModuleHandleW(null()),
            null(),
        );
        SendMessageW(child, WM_SETFONT, context().normal as usize, 0);
        SetWindowSubclass(child, Some(button_proc), 1, 0);
        child
    }
}
unsafe extern "system" fn button_proc(
    hwnd: HWND,
    msg: u32,
    wp: WPARAM,
    lp: LPARAM,
    _id: usize,
    _data: usize,
) -> LRESULT {
    unsafe {
        if matches!(
            msg,
            WM_MOUSEMOVE | WM_MOUSELEAVE | WM_SETFOCUS | WM_KILLFOCUS
        ) {
            if matches!(GetDlgCtrlID(hwnd), REC_KEY | PORT_KEY) {
                if msg == WM_SETFOCUS {
                    UnregisterHotKey(context().main, 1);
                    UnregisterHotKey(context().main, 2);
                } else if msg == WM_KILLFOCUS {
                    PostMessageW(context().main, WM_APP + 2, 0, 0);
                }
            }
            if msg == WM_MOUSEMOVE {
                let mut tracking = TRACKMOUSEEVENT {
                    cbSize: size_of::<TRACKMOUSEEVENT>() as u32,
                    dwFlags: TME_LEAVE,
                    hwndTrack: hwnd,
                    dwHoverTime: 0,
                };
                TrackMouseEvent(&mut tracking);
            }
            InvalidateRect(hwnd, null(), 0);
        }
        DefSubclassProc(hwnd, msg, wp, lp)
    }
}
#[allow(clippy::too_many_arguments)]
unsafe fn edit(
    parent: HWND,
    id: i32,
    value: &str,
    x: i32,
    y: i32,
    w: i32,
    h: i32,
    multiline: bool,
) -> HWND {
    unsafe {
        let style = if multiline {
            ES_MULTILINE | ES_AUTOVSCROLL | ES_READONLY
        } else {
            ES_AUTOHSCROLL
        };
        let child = CreateWindowExW(
            0,
            wide("EDIT").as_ptr(),
            wide(&value.replace('\n', "\r\n")).as_ptr(),
            WS_CHILD | WS_VISIBLE | WS_TABSTOP | style as u32,
            scaled(x),
            scaled(y),
            scaled(w),
            scaled(h),
            parent,
            id as usize as _,
            GetModuleHandleW(null()),
            null(),
        );
        SendMessageW(child, WM_SETFONT, context().normal as usize, 0);
        child
    }
}
unsafe fn window(title: &str, kind: isize, w: i32, h: i32, owner: HWND) -> Result<HWND, String> {
    unsafe {
        let overlay = kind == OVERLAY_KIND;
        let ex = if overlay {
            WS_EX_TOOLWINDOW | WS_EX_TOPMOST | WS_EX_NOACTIVATE | WS_EX_LAYERED
        } else {
            0
        };
        let style = if overlay {
            WS_POPUP
        } else if kind == RESULT_KIND || kind == ERROR_KIND {
            WS_CAPTION | WS_SYSMENU
        } else {
            WS_CAPTION | WS_SYSMENU | WS_MINIMIZEBOX
        };
        let mut area = rect(0, 0, scaled(w), scaled(h));
        if !overlay {
            AdjustWindowRectExForDpi(&mut area, style, 0, ex, (96.0 * context().scale) as u32);
        }
        let sw = GetSystemMetrics(SM_CXSCREEN);
        let sh = GetSystemMetrics(SM_CYSCREEN);
        let width = area.right - area.left;
        let height = area.bottom - area.top;
        let hwnd = CreateWindowExW(
            ex,
            wide("GigaDictationRustUI").as_ptr(),
            wide(title).as_ptr(),
            style,
            (sw - width) / 2,
            (sh - height) / 2,
            width,
            height,
            owner,
            null_mut(),
            GetModuleHandleW(null()),
            kind as *const _,
        );
        if hwnd.is_null() {
            return Err(format!("CreateWindowExW failed: {}", GetLastError()));
        }
        SendMessageW(
            hwnd,
            WM_SETICON,
            ICON_SMALL as usize,
            context().small_icon as isize,
        );
        SendMessageW(hwnd, WM_SETICON, ICON_BIG as usize, context().icon as isize);
        Ok(hwnd)
    }
}

unsafe fn create_ui() -> Result<(), String> {
    unsafe {
        let main = window("Giga Dictation", MAIN_KIND, 450, 780, null_mut())?;
        CONTEXT.with(|c| c.borrow_mut().main = main);
        let title = label(main, 10, "Голосом — в текст", 30, 28, 390, 40, false);
        SendMessageW(title, WM_SETFONT, context().title as usize, 0);
        label(
            main,
            11,
            "VoxLock + GigaAM-v4 RNNT · Локально",
            30,
            78,
            390,
            23,
            false,
        );
        label(
            main,
            12,
            "Начать / завершить запись",
            30,
            124,
            390,
            24,
            false,
        );
        button(main, REC_KEY, "Ctrl+Space", 30, 156, 390, 44);
        label(
            main,
            13,
            "Нажмите на поле и зажмите нужное сочетание.\nРаботает в русской и английской раскладке.",
            30,
            216,
            390,
            40,
            true,
        );
        button(main, SAVE_REC, "Сохранить сочетание", 30, 263, 390, 40);
        label(
            main,
            14,
            "Освободить порт / завершить программу",
            30,
            320,
            390,
            24,
            false,
        );
        button(main, PORT_KEY, "Ctrl+Shift+P", 30, 352, 390, 44);
        button(
            main,
            SAVE_PORT,
            "Сохранить сочетание для порта",
            30,
            412,
            390,
            40,
        );
        label(
            main,
            15,
            "Подготовка Python и библиотек…",
            30,
            468,
            390,
            44,
            false,
        );
        label(
            main,
            17,
            "Прошло 0 с · подготовка к записи",
            30,
            516,
            390,
            24,
            true,
        );
        label(main, 16, ui::HELP, 30, 570, 395, 137, true);
        button(main, HIDE, "Свернуть в трей", 30, 713, 390, 40);

        let port = window("Порт и процессы", PORT_KIND, 390, 580, null_mut())?;
        CONTEXT.with(|c| c.borrow_mut().port = port);
        label(
            port,
            20,
            "Принудительно завершить процессы, занявшие TCP/\nUDP-порт.",
            24,
            30,
            342,
            42,
            false,
        );
        let input = edit(port, PORT_EDIT, "", 37, 98, 315, 22, false);
        SendMessageW(
            input,
            EM_SETCUEBANNER,
            1,
            wide("Номер порта, например 3000").as_ptr() as isize,
        );
        SendMessageW(input, EM_SETLIMITTEXT, 8, 0);
        button(port, RELEASE, "Освободить порт", 24, 143, 342, 40);
        label(
            port,
            22,
            "Завершить все процессы по имени",
            24,
            204,
            342,
            24,
            false,
        );
        let process_input = edit(port, PROCESS_EDIT, "", 37, 248, 315, 22, false);
        SendMessageW(
            process_input,
            EM_SETCUEBANNER,
            1,
            wide("notepad.exe или notepad").as_ptr() as isize,
        );
        SendMessageW(process_input, EM_SETLIMITTEXT, 255, 0);
        label(
            port,
            23,
            "Выберите мышью или ↓ и Enter",
            24,
            286,
            342,
            18,
            true,
        );
        let list = CreateWindowExW(
            0,
            wide("LISTBOX").as_ptr(),
            null(),
            WS_CHILD
                | WS_VISIBLE
                | WS_TABSTOP
                | WS_VSCROLL
                | WS_BORDER
                | LBS_NOTIFY as u32
                | LBS_NOINTEGRALHEIGHT as u32,
            scaled(24),
            scaled(308),
            scaled(342),
            scaled(100),
            port,
            PROCESS_LIST as usize as _,
            GetModuleHandleW(null()),
            null(),
        );
        SendMessageW(list, WM_SETFONT, context().normal as usize, 0);
        button(port, STOP_PROCESS, "Завершить программу", 24, 424, 342, 40);
        label(
            port,
            21,
            "Если прав недостаточно, Windows запросит\nразрешение администратора.",
            24,
            482,
            345,
            86,
            false,
        );

        let overlay = window(
            "Giga Dictation — потоковая запись",
            OVERLAY_KIND,
            ui::surface::WIDTH,
            ui::surface::HEIGHT,
            null_mut(),
        )?;
        CONTEXT.with(|c| c.borrow_mut().overlay = overlay);
        SetTimer(overlay, 1, 33, None);
        overlay_tooltips(overlay);

        let result = window("Распознанный текст", RESULT_KIND, 500, 330, null_mut())?;
        CONTEXT.with(|c| c.borrow_mut().result = result);
        label(result, 30, "", 20, 18, 460, 55, false);
        edit(result, 302, "", 32, 88, 436, 165, true);
        button(result, COPY, "Скопировать и закрыть", 20, 273, 460, 40);

        let error = window("Giga Dictation", ERROR_KIND, 500, 230, null_mut())?;
        CONTEXT.with(|c| c.borrow_mut().error = error);
        let heading = label(error, 40, "", 24, 20, 452, 32, false);
        SendMessageW(heading, WM_SETFONT, context().normal as usize, 0);
        label(error, 41, "", 24, 61, 452, 100, false);
        button(error, RETRY, "Повторить", 210, 174, 125, 36);
        button(error, CLOSE, "Закрыть", 347, 174, 125, 36);
        Ok(())
    }
}

unsafe fn get_text(hwnd: HWND) -> String {
    unsafe {
        let n = GetWindowTextLengthW(hwnd);
        let mut text = vec![0u16; (n + 1) as usize];
        GetWindowTextW(hwnd, text.as_mut_ptr(), n + 1);
        String::from_utf16_lossy(&text[..n as usize])
    }
}

unsafe fn overlay_tooltips(overlay: HWND) {
    use std::sync::LazyLock;
    static FINISH: LazyLock<Vec<u16>> =
        LazyLock::new(|| wide("Завершить запись — последние слова будут дописаны"));
    static CANCEL: LazyLock<Vec<u16>> =
        LazyLock::new(|| wide("Остановить запись; уже введённый текст останется"));
    unsafe {
        let tip = CreateWindowExW(
            WS_EX_TOPMOST | WS_EX_NOACTIVATE,
            wide("tooltips_class32").as_ptr(),
            null(),
            WS_POPUP | TTS_ALWAYSTIP,
            0,
            0,
            0,
            0,
            overlay,
            null_mut(),
            GetModuleHandleW(null()),
            null(),
        );
        CONTEXT.with(|c| c.borrow_mut().overlay_tip = tip);
        for (id, x, width, value) in [
            (1, 4, 154, FINISH.as_ptr()),
            (2, ui::surface::CANCEL_X, 32, CANCEL.as_ptr()),
        ] {
            let tool = TTTOOLINFOW {
                cbSize: size_of::<TTTOOLINFOW>() as u32,
                uFlags: TTF_SUBCLASS,
                hwnd: overlay,
                uId: id,
                rect: rect(
                    overlay_scaled(x),
                    0,
                    overlay_scaled(width),
                    overlay_scaled(ui::surface::HEIGHT),
                ),
                lpszText: value as *mut u16,
                ..zeroed()
            };
            SendMessageW(tip, TTM_ADDTOOLW, 0, &tool as *const TTTOOLINFOW as isize);
        }
    }
}
unsafe fn update_overlay_tool_rects() {
    unsafe {
        let c = context();
        if c.overlay_tip.is_null() {
            return;
        }
        for (id, x, width) in [(1, 4, 154), (2, ui::surface::CANCEL_X, 32)] {
            let tool = TTTOOLINFOW {
                cbSize: size_of::<TTTOOLINFOW>() as u32,
                hwnd: c.overlay,
                uId: id,
                rect: rect(
                    overlay_scaled(x),
                    0,
                    overlay_scaled(width),
                    overlay_scaled(ui::surface::HEIGHT),
                ),
                ..zeroed()
            };
            SendMessageW(
                c.overlay_tip,
                TTM_NEWTOOLRECTW,
                0,
                &tool as *const TTTOOLINFOW as isize,
            );
        }
    }
}

unsafe fn set_text(parent: HWND, id: i32, value: &str) {
    unsafe {
        let child = GetDlgItem(parent, id);
        if get_text(child) != value {
            SetWindowTextW(child, wide(value).as_ptr());
        }
    }
}

unsafe fn choose_suggestion() -> bool {
    unsafe {
        let index = SendMessageW(GetDlgItem(context().port, PROCESS_LIST), LB_GETCURSEL, 0, 0);
        if index < 0 {
            return false;
        }
        let name =
            SUGGESTIONS.with(|items| items.borrow().get(index as usize).map(|p| p.name.clone()));
        let Some(name) = name else {
            return false;
        };
        SUGGESTIONS_UPDATING.with(|flag| flag.set(true));
        SetWindowTextW(
            GetDlgItem(context().port, PROCESS_EDIT),
            wide(&name).as_ptr(),
        );
        SUGGESTIONS_UPDATING.with(|flag| flag.set(false));
        true
    }
}

unsafe fn update_suggestions(query: String, result: Result<Vec<ProcessSuggestion>, String>) {
    unsafe {
        let c = context();
        // A late reply must not replace the results after typing or selecting a name.
        if get_text(GetDlgItem(c.port, PROCESS_EDIT)) != query {
            return;
        }
        let (items, hint) = match result {
            Ok(items) => {
                let hint = if items.is_empty() {
                    "Совпадений нет".into()
                } else {
                    format!("Найдено: {}. Выберите мышью или ↓ и Enter", items.len())
                };
                (items, hint)
            }
            Err(error) => (vec![], format!("Ошибка списка: {error}")),
        };
        let labels: Vec<_> = items
            .iter()
            .map(|p| wide(&format!("{}  ·  {}", p.name, p.instances)))
            .collect();
        SUGGESTIONS_UPDATING.with(|flag| flag.set(true));
        SUGGESTIONS.with(|stored| *stored.borrow_mut() = items);
        let list = GetDlgItem(c.port, PROCESS_LIST);
        SendMessageW(list, WM_SETREDRAW, 0, 0);
        SendMessageW(list, LB_RESETCONTENT, 0, 0);
        for label in &labels {
            SendMessageW(list, LB_ADDSTRING, 0, label.as_ptr() as isize);
        }
        EnableWindow(list, if labels.is_empty() { 0 } else { 1 });
        SendMessageW(list, WM_SETREDRAW, 1, 0);
        InvalidateRect(list, null(), 1);
        set_text(c.port, 23, &hint);
        SUGGESTIONS_UPDATING.with(|flag| flag.set(false));
    }
}

unsafe extern "system" fn window_proc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    unsafe {
        if msg == WM_NCCREATE {
            let create = &*(lp as *const CREATESTRUCTW);
            SetWindowLongPtrW(hwnd, GWLP_USERDATA, create.lpCreateParams as isize);
        }
        let kind = GetWindowLongPtrW(hwnd, GWLP_USERDATA);
        match msg {
            WM_ERASEBKGND => return 1,
            WM_PAINT => {
                paint_window(hwnd, kind);
                return 0;
            }
            WM_DRAWITEM => {
                draw_control(&*(lp as *const DRAWITEMSTRUCT));
                return 1;
            }
            WM_MEASUREITEM => {
                let item = &mut *(lp as *mut MEASUREITEMSTRUCT);
                if item.CtlType == ODT_MENU {
                    item.itemWidth = scaled(260) as u32;
                    item.itemHeight = scaled(if item.itemID == 601 { 8 } else { 34 }) as u32;
                    return 1;
                }
            }
            WM_CTLCOLORSTATIC | WM_CTLCOLOREDIT | WM_CTLCOLORLISTBOX => {
                let dc = wp as HDC;
                let id = GetDlgCtrlID(lp as HWND);
                SetTextColor(
                    dc,
                    color(if [11, 13, 15, 16, 21, 23].contains(&id) {
                        ui::MUTED
                    } else {
                        ui::TEXT
                    }),
                );
                let field = msg == WM_CTLCOLOREDIT || msg == WM_CTLCOLORLISTBOX || (id == 302);
                SetBkColor(dc, color(if field { ui::FIELD } else { ui::BG }));
                return if field {
                    context().field
                } else {
                    context().background
                } as isize;
            }
            WM_COMMAND => {
                let id = (wp & 0xffff) as i32;
                let notification = ((wp >> 16) & 0xffff) as u32;
                if id == PROCESS_EDIT
                    && notification == EN_CHANGE
                    && !SUGGESTIONS_UPDATING.with(Cell::get)
                {
                    enqueue(Command::SearchProcesses(get_text(GetDlgItem(
                        context().port,
                        PROCESS_EDIT,
                    ))));
                    return 0;
                }
                if id == PROCESS_LIST
                    && !SUGGESTIONS_UPDATING.with(Cell::get)
                    && (notification == LBN_SELCHANGE || notification == LBN_DBLCLK)
                {
                    choose_suggestion();
                    if notification == LBN_DBLCLK {
                        SetFocus(GetDlgItem(context().port, STOP_PROCESS));
                    }
                    return 0;
                }
                if notification == BN_CLICKED || lp == 0 {
                    on_action(id);
                }
                return 0;
            }
            WM_CLOSE => {
                enqueue(if kind == ERROR_KIND || kind == RESULT_KIND {
                    Command::CloseDialog
                } else if kind == OVERLAY_KIND {
                    Command::Cancel
                } else if kind == PORT_KIND {
                    Command::HidePort
                } else {
                    Command::Hide
                });
                return 0;
            }
            WM_SIZE if wp == SIZE_MINIMIZED as usize => {
                enqueue(Command::Hide);
                return 0;
            }
            WM_CONTEXTMENU if kind != OVERLAY_KIND => {
                menu(hwnd);
                return 0;
            }
            WM_LBUTTONUP if kind == OVERLAY_KIND => {
                if ui::surface::PanelLayout::at_dpi(context().overlay_dpi)
                    .cancel_hit((lp as u32 & 0xffff) as i32)
                {
                    enqueue(Command::Cancel);
                } else {
                    enqueue(Command::Toggle);
                }
                return 0;
            }
            WM_DPICHANGED if kind == OVERLAY_KIND => {
                CONTEXT.with(|c| c.borrow_mut().overlay_dpi = wp as u32 & 0xffff);
                let size = ui::surface::PanelLayout::at_dpi(context().overlay_dpi).size();
                let proposed = &*(lp as *const RECT);
                SetWindowPos(
                    hwnd,
                    null_mut(),
                    proposed.left,
                    proposed.top,
                    size.0,
                    size.1,
                    SWP_NOACTIVATE | SWP_NOZORDER,
                );
                update_overlay_tool_rects();
                render_overlay(hwnd);
                return 0;
            }
            WM_MOUSEACTIVATE if kind == OVERLAY_KIND => return MA_NOACTIVATE as isize,
            WM_TIMER if kind == OVERLAY_KIND => {
                if IsWindowVisible(hwnd) != 0 {
                    render_overlay(hwnd);
                }
                return 0;
            }
            WM_TIMER if kind == MAIN_KIND => {
                let c = context();
                if c.phase == Some(Phase::Loading) {
                    let elapsed = c
                        .loading_started
                        .map(|t| t.elapsed().as_secs())
                        .unwrap_or(0);
                    if c.loading_second != Some(elapsed) {
                        let hint = if elapsed >= 30 {
                            "первый запуск может занять несколько минут"
                        } else {
                            "подготовка к записи"
                        };
                        set_text(c.main, 17, &format!("Прошло {elapsed} с · {hint}"));
                        CONTEXT.with(|c| c.borrow_mut().loading_second = Some(elapsed));
                    }
                    let bar = rect(scaled(30), scaled(546), scaled(390), scaled(10));
                    InvalidateRect(c.main, &bar, 0);
                }
                return 0;
            }
            WM_HOTKEY => {
                if IsWindowVisible(context().error) != 0 || IsWindowVisible(context().result) != 0 {
                    return 0;
                }
                if matches!(GetDlgCtrlID(GetFocus()), REC_KEY | PORT_KEY) {
                    return 0;
                }
                enqueue(if wp == 1 {
                    Command::Toggle
                } else {
                    Command::ShowPort
                });
                return 0;
            }
            TRAY_MSG => {
                match lp as u32 & 0xffff {
                    WM_LBUTTONUP | WM_LBUTTONDBLCLK => enqueue(Command::ShowSettings),
                    WM_RBUTTONUP | WM_CONTEXTMENU => menu(hwnd),
                    _ => {}
                }
                return 0;
            }
            m if m == WM_APP + 2 => {
                let view = CURRENT.with(|v| v.borrow().clone());
                if let Some(view) = view {
                    register_shortcuts(&view);
                }
                return 0;
            }
            _ => {}
        }
        DefWindowProcW(hwnd, msg, wp, lp)
    }
}

unsafe fn on_action(id: i32) {
    unsafe {
        let c = context();
        let modal = if IsWindowVisible(c.error) != 0 {
            c.error
        } else if IsWindowVisible(c.result) != 0 {
            c.result
        } else {
            null_mut()
        };
        if !modal.is_null() && !matches!(id, RETRY | CLOSE | COPY | EXIT) {
            show(modal);
            return;
        }
    }
    match id {
        SAVE_REC => enqueue(Command::Save(false)),
        SAVE_PORT => enqueue(Command::Save(true)),
        HIDE => enqueue(Command::Hide),
        SETTINGS => enqueue(Command::ShowSettings),
        PORT => enqueue(Command::ShowPort),
        RECORD => enqueue(Command::Toggle),
        LOADING => enqueue(Command::Reload),
        RELEASE => unsafe {
            enqueue(Command::Port(get_text(GetDlgItem(
                context().port,
                PORT_EDIT,
            ))));
        },
        STOP_PROCESS => unsafe {
            enqueue(Command::Process(get_text(GetDlgItem(
                context().port,
                PROCESS_EDIT,
            ))));
        },
        COPY => unsafe {
            let value = CURRENT.with(|v| {
                v.borrow()
                    .as_ref()
                    .map(|v| v.recognized_text.clone())
                    .unwrap_or_default()
            });
            if copy_to_clipboard(context().result, &value) {
                enqueue(Command::CloseDialog);
            } else {
                message("Не удалось скопировать текст. Повторите попытку.");
            }
        },
        RETRY => enqueue(Command::Retry),
        CLOSE => enqueue(Command::CloseDialog),
        EXIT => enqueue(Command::Quit),
        ABOUT => unsafe {
            message(ui::APP_HELP);
        },
        _ => {}
    }
}

unsafe fn render_overlay(hwnd: HWND) {
    unsafe {
        let c = context();
        let caption = CURRENT.with(|v| {
            v.borrow()
                .as_ref()
                .map(|v| v.status.clone())
                .unwrap_or_default()
        });
        ui::surface::recording_panel(
            hwnd,
            ui::surface::PanelLayout::at_dpi(c.overlay_dpi),
            c.started
                .map(|t| t.elapsed().as_secs_f32())
                .unwrap_or_default(),
            c.level,
            matches!(c.phase, Some(Phase::Processing | Phase::Pasting)),
            &caption,
        );
    }
}

unsafe fn paint_window(hwnd: HWND, kind: isize) {
    unsafe {
        let mut paint: PAINTSTRUCT = zeroed();
        let dc = BeginPaint(hwnd, &mut paint);
        let mut area: RECT = zeroed();
        GetClientRect(hwnd, &mut area);
        if kind == OVERLAY_KIND {
            EndPaint(hwnd, &paint);
            render_overlay(hwnd);
            return;
        }
        FillRect(dc, &area, context().background);
        match kind {
            MAIN_KIND if context().phase == Some(Phase::Loading) => {
                let elapsed = context()
                    .loading_started
                    .map(|t| t.elapsed().as_secs_f32())
                    .unwrap_or(0.0);
                rounded(
                    dc,
                    rect(scaled(30), scaled(546), scaled(390), scaled(10)),
                    ui::FIELD,
                    ui::FIELD,
                    scaled(10),
                );
                let offset = ((elapsed * 0.6).sin() * 0.5 + 0.5) * 300.0;
                rounded(
                    dc,
                    rect(
                        scaled(30 + offset as i32),
                        scaled(546),
                        scaled(90),
                        scaled(10),
                    ),
                    0x9985f5,
                    0x9985f5,
                    scaled(10),
                );
            }
            PORT_KIND => {
                rounded(
                    dc,
                    rect(scaled(24), scaled(236), scaled(342), scaled(44)),
                    ui::FIELD,
                    0x3a4252,
                    scaled(18),
                );
                rounded(
                    dc,
                    rect(scaled(24), scaled(86), scaled(342), scaled(44)),
                    ui::FIELD,
                    0x3a4252,
                    scaled(18),
                );
            }
            RESULT_KIND => rounded(
                dc,
                rect(scaled(20), scaled(77), scaled(460), scaled(187)),
                ui::FIELD,
                0x3a4252,
                scaled(18),
            ),
            OVERLAY_KIND => {}
            _ => {}
        }
        EndPaint(hwnd, &paint);
    }
}

unsafe fn draw_control(item: &DRAWITEMSTRUCT) {
    unsafe {
        if item.CtlType == ODT_MENU {
            let selected = item.itemState & ODS_SELECTED != 0;
            let brush = CreateSolidBrush(color(if selected { 0x343e4f } else { ui::FIELD }));
            FillRect(item.hDC, &item.rcItem, brush);
            DeleteObject(brush);
            if item.itemID == 601 {
                let pen = CreatePen(PS_SOLID, 1, color(0x3a4252));
                let old = SelectObject(item.hDC, pen);
                let y = (item.rcItem.top + item.rcItem.bottom) / 2;
                MoveToEx(item.hDC, item.rcItem.left + scaled(5), y, null_mut());
                LineTo(item.hDC, item.rcItem.right - scaled(5), y);
                SelectObject(item.hDC, old);
                DeleteObject(pen);
                return;
            }
            let mut area = item.rcItem;
            area.left += scaled(20);
            area.right -= scaled(20);
            text(
                item.hDC,
                menu_label(item.itemID as i32),
                area,
                context().normal,
                ui::TEXT,
                DT_LEFT | DT_VCENTER | DT_SINGLELINE,
            );
            if item.itemID == 600 {
                text(
                    item.hDC,
                    "›",
                    area,
                    context().normal,
                    ui::TEXT,
                    DT_RIGHT | DT_VCENTER | DT_SINGLELINE,
                );
            }
            return;
        }
        let id = item.CtlID as i32;
        let field = id == REC_KEY || id == PORT_KEY;
        let focused = item.itemState & ODS_FOCUS != 0;
        let down = item.itemState & ODS_SELECTED != 0;
        let mut point: POINT = zeroed();
        GetCursorPos(&mut point);
        ScreenToClient(item.hwndItem, &mut point);
        let hover = point.x >= 0
            && point.x < item.rcItem.right
            && point.y >= 0
            && point.y < item.rcItem.bottom;
        let primary = id == SAVE_REC || id == RELEASE || id == STOP_PROCESS;
        let fill = if field {
            ui::FIELD
        } else if primary {
            if down {
                0x6353db
            } else if hover {
                0x8477fa
            } else {
                ui::PRIMARY
            }
        } else if down {
            0x202530
        } else if hover {
            0x343e4f
        } else {
            ui::BUTTON
        };
        FillRect(item.hDC, &item.rcItem, context().background);
        rounded(
            item.hDC,
            item.rcItem,
            fill,
            if focused {
                ui::PRIMARY
            } else if field {
                0x3a4252
            } else {
                fill
            },
            scaled(18),
        );
        let value = get_text(item.hwndItem);
        let mut area = item.rcItem;
        if field {
            area.left += scaled(13);
        }
        text(
            item.hDC,
            &value,
            area,
            context().normal,
            ui::TEXT,
            DT_VCENTER | DT_SINGLELINE | if field { DT_LEFT } else { DT_CENTER },
        );
    }
}

fn menu_label(id: i32) -> &'static str {
    match id {
        SETTINGS => "Настройки",
        PORT => "Порт и процессы…",
        HIDE => "Свернуть в трей",
        EXIT => "Выход",
        RECORD => "Начать / завершить запись",
        LOADING => "Перезапустить модели",
        ABOUT => "О программе",
        600 => "Демонстрация UI",
        _ => "",
    }
}

unsafe fn style_menu(menu: HMENU) {
    unsafe {
        let appearance = MENUINFO {
            cbSize: size_of::<MENUINFO>() as u32,
            fMask: MIM_BACKGROUND,
            hbrBack: context().field,
            ..zeroed()
        };
        SetMenuInfo(menu, &appearance);
        for position in 0..GetMenuItemCount(menu) {
            let mut item: MENUITEMINFOW = zeroed();
            item.cbSize = size_of::<MENUITEMINFOW>() as u32;
            item.fMask = MIIM_FTYPE | MIIM_ID;
            GetMenuItemInfoW(menu, position as u32, 1, &mut item);
            if item.fType & MFT_SEPARATOR != 0 {
                item.fType &= !MFT_SEPARATOR;
                item.wID = 601;
                item.fMask |= MIIM_STATE;
                item.fState = MFS_DISABLED;
            }
            if item.wID == u32::MAX {
                item.wID = 600;
            }
            item.fType |= MFT_OWNERDRAW;
            SetMenuItemInfoW(menu, position as u32, 1, &item);
        }
    }
}

unsafe fn menu(hwnd: HWND) {
    unsafe {
        let menu = CreatePopupMenu();
        for (id, name) in [
            (SETTINGS, "Настройки"),
            (PORT, "Порт и процессы…"),
            (HIDE, "Свернуть в трей"),
        ] {
            AppendMenuW(menu, MF_STRING, id as usize, wide(name).as_ptr());
        }
        AppendMenuW(menu, MF_SEPARATOR, 0, null());
        AppendMenuW(menu, MF_STRING, EXIT as usize, wide("Выход").as_ptr());
        AppendMenuW(menu, MF_SEPARATOR, 0, null());
        AppendMenuW(
            menu,
            MF_STRING,
            RECORD as usize,
            wide("Начать / завершить запись").as_ptr(),
        );
        AppendMenuW(
            menu,
            MF_STRING,
            LOADING as usize,
            wide("Перезапустить модели").as_ptr(),
        );
        AppendMenuW(
            menu,
            MF_STRING,
            ABOUT as usize,
            wide("О программе").as_ptr(),
        );
        style_menu(menu);
        let mut point: POINT = zeroed();
        GetCursorPos(&mut point);
        SetForegroundWindow(hwnd);
        let choice = TrackPopupMenu(
            menu,
            TPM_RETURNCMD | TPM_RIGHTBUTTON,
            point.x,
            point.y,
            0,
            hwnd,
            null(),
        );
        DestroyMenu(menu);
        if choice != 0 {
            on_action(choice);
        }
        PostMessageW(hwnd, WM_NULL, 0, 0);
    }
}

unsafe fn message(value: &str) {
    unsafe {
        MessageBoxW(
            context().main,
            wide(value).as_ptr(),
            wide("Giga Dictation").as_ptr(),
            MB_OK | MB_ICONINFORMATION,
        );
    }
}

unsafe fn copy_to_clipboard(owner: HWND, value: &str) -> bool {
    unsafe {
        if OpenClipboard(owner) == 0 {
            return false;
        }
        let text = wide(value);
        let bytes = text.len() * 2;
        let data = GlobalAlloc(GMEM_MOVEABLE, bytes);
        if data.is_null() {
            CloseClipboard();
            return false;
        }
        let ptr = GlobalLock(data) as *mut u16;
        if ptr.is_null() {
            GlobalFree(data);
            CloseClipboard();
            return false;
        }
        std::ptr::copy_nonoverlapping(text.as_ptr(), ptr, text.len());
        GlobalUnlock(data);
        let success = EmptyClipboard() != 0 && !SetClipboardData(13, data).is_null();
        if !success {
            GlobalFree(data);
        }
        CloseClipboard();
        success
    }
}

fn key_name(vk: u32) -> Option<String> {
    match vk {
        0x30..=0x39 | 0x41..=0x5a => char::from_u32(vk).map(|c| c.to_string()),
        0x70..=0x87 => Some(format!("F{}", vk - 0x70 + 1)),
        0x20 => Some("Space".into()),
        0x25 => Some("Left".into()),
        0x26 => Some("Up".into()),
        0x27 => Some("Right".into()),
        0x28 => Some("Down".into()),
        0x24 => Some("Home".into()),
        0x23 => Some("End".into()),
        0x21 => Some("PgUp".into()),
        0x22 => Some("PgDown".into()),
        0x2d => Some("Insert".into()),
        0x2e => Some("Delete".into()),
        _ => None,
    }
}
fn vk_for(shortcut: &Shortcut) -> u32 {
    (0x20..=0x87)
        .find(|vk| key_name(*vk).as_deref() == Some(shortcut.key.as_str()))
        .unwrap_or(0)
}
unsafe fn current_shortcut(vk: u32) -> Option<Shortcut> {
    unsafe {
        Some(Shortcut {
            ctrl: GetKeyState(VK_CONTROL as i32) < 0,
            alt: GetKeyState(VK_MENU as i32) < 0,
            shift: GetKeyState(VK_SHIFT as i32) < 0,
            win: GetKeyState(VK_LWIN as i32) < 0 || GetKeyState(VK_RWIN as i32) < 0,
            key: key_name(vk)?,
        })
    }
}
unsafe fn register_shortcuts(view: &View) -> bool {
    unsafe {
        UnregisterHotKey(context().main, 1);
        UnregisterHotKey(context().main, 2);
        let mut success = true;
        for (id, key) in [(1, &view.settings.recording), (2, &view.settings.port)] {
            let mods = MOD_NOREPEAT
                | if key.ctrl { MOD_CONTROL } else { 0 }
                | if key.alt { MOD_ALT } else { 0 }
                | if key.shift { MOD_SHIFT } else { 0 }
                | if key.win { MOD_WIN } else { 0 };
            if RegisterHotKey(context().main, id, mods, vk_for(key)) == 0 {
                success = false;
            }
        }
        success
    }
}

unsafe fn pretranslate(msg: &MSG, controller: &Controller) -> bool {
    unsafe {
        if !matches!(msg.message, WM_KEYDOWN | WM_SYSKEYDOWN) {
            return false;
        }
        let key = msg.wParam as u32;
        let focus = GetFocus();
        let id = GetDlgCtrlID(focus);
        if IsWindowVisible(context().error) != 0 || IsWindowVisible(context().result) != 0 {
            if key == VK_ESCAPE as u32 {
                enqueue(Command::CloseDialog);
                return true;
            }
            return false;
        }
        if id == REC_KEY || id == PORT_KEY {
            if key == VK_TAB as u32 {
                return false;
            }
            if key == VK_ESCAPE as u32 {
                SetFocus(context().main);
                return true;
            }
            if let Some(shortcut) = current_shortcut(key) {
                enqueue(Command::Capture(id == PORT_KEY, shortcut));
            }
            return true;
        }
        if key == VK_F1 as u32 {
            menu(context().main);
            return true;
        }
        if id == PROCESS_EDIT && key == VK_DOWN as u32 {
            let list = GetDlgItem(context().port, PROCESS_LIST);
            if SendMessageW(list, LB_GETCOUNT, 0, 0) > 0 {
                SendMessageW(list, LB_SETCURSEL, 0, 0);
                SetFocus(list);
                choose_suggestion();
            }
            return true;
        }
        if id == PROCESS_LIST && key == VK_ESCAPE as u32 {
            SetFocus(GetDlgItem(context().port, PROCESS_EDIT));
            return true;
        }
        if matches!(id, PROCESS_EDIT | PROCESS_LIST) && key == VK_RETURN as u32 {
            choose_suggestion();
            SetFocus(GetDlgItem(context().port, STOP_PROCESS));
            return true;
        }
        if key == VK_ESCAPE as u32 {
            if controller.view.phase == Phase::Recording {
                enqueue(Command::Cancel);
            } else if IsWindowVisible(context().error) != 0
                || IsWindowVisible(context().result) != 0
            {
                enqueue(Command::CloseDialog);
            } else if IsWindowVisible(context().port) != 0 {
                enqueue(Command::HidePort);
            } else {
                enqueue(Command::Hide);
            }
            return true;
        }
        if key == VK_RETURN as u32 && IsWindowVisible(context().port) != 0 {
            on_action(if id == PROCESS_EDIT || id == STOP_PROCESS {
                STOP_PROCESS
            } else {
                RELEASE
            });
            return true;
        }
        if let Some(shortcut) = current_shortcut(key) {
            if shortcut == controller.view.settings.recording {
                enqueue(Command::Toggle);
                return true;
            }
            if shortcut == controller.view.settings.port {
                enqueue(Command::ShowPort);
                return true;
            }
        }
        false
    }
}

unsafe fn show(hwnd: HWND) {
    unsafe {
        ShowWindow(hwnd, SW_SHOWNORMAL);
        SetForegroundWindow(hwnd);
    }
}
unsafe fn show_overlay() {
    unsafe {
        let mut info: GUITHREADINFO = zeroed();
        info.cbSize = size_of::<GUITHREADINFO>() as u32;
        let mut point: POINT = zeroed();
        if let Some(anchor) = context().anchor {
            point = anchor;
        } else if GetGUIThreadInfo(0, &mut info) != 0 && !info.hwndCaret.is_null() {
            point = POINT {
                x: info.rcCaret.right + 8,
                y: info.rcCaret.top,
            };
            ClientToScreen(info.hwndCaret, &mut point);
        } else {
            GetCursorPos(&mut point);
            point.x += 12;
            point.y += 12;
        }
        let monitor = MonitorFromPoint(point, MONITOR_DEFAULTTONEAREST);
        let (mut dpi_x, mut dpi_y) = (0, 0);
        if GetDpiForMonitor(monitor, MDT_EFFECTIVE_DPI, &mut dpi_x, &mut dpi_y) >= 0 {
            CONTEXT.with(|c| c.borrow_mut().overlay_dpi = dpi_x);
        }
        update_overlay_tool_rects();
        let mut monitor_info: MONITORINFO = zeroed();
        monitor_info.cbSize = size_of::<MONITORINFO>() as u32;
        if GetMonitorInfoW(monitor, &mut monitor_info) != 0 {
            point.x = point.x.clamp(
                monitor_info.rcWork.left + 4,
                (monitor_info.rcWork.right - overlay_scaled(ui::surface::WIDTH) - 4)
                    .max(monitor_info.rcWork.left + 4),
            );
            point.y = point.y.clamp(
                monitor_info.rcWork.top + 4,
                (monitor_info.rcWork.bottom - overlay_scaled(ui::surface::HEIGHT) - 4)
                    .max(monitor_info.rcWork.top + 4),
            );
        }
        CONTEXT.with(|c| c.borrow_mut().started = Some(Instant::now()));
        SetWindowPos(
            context().overlay,
            HWND_TOPMOST,
            point.x,
            point.y,
            overlay_scaled(ui::surface::WIDTH),
            overlay_scaled(ui::surface::HEIGHT),
            SWP_NOACTIVATE | SWP_SHOWWINDOW,
        );
    }
}

unsafe fn publish(controller: &Controller) {
    unsafe {
        CURRENT.with(|v| *v.borrow_mut() = Some(controller.view.clone()));
        CONTEXT.with(|c| {
            let mut c = c.borrow_mut();
            if controller.view.phase == Phase::Loading && c.loading_started.is_none() {
                c.loading_started = Some(Instant::now());
                c.loading_second = None;
            } else if controller.view.phase != Phase::Loading {
                c.loading_started = None;
                c.loading_second = None;
            }
            c.phase = Some(controller.view.phase);
        });
        let c = context();
        let v = &controller.view;
        set_text(c.main, REC_KEY, &v.draft_recording.label());
        set_text(c.main, PORT_KEY, &v.draft_port.label());
        set_text(c.main, 15, &v.status);
        if v.phase != Phase::Loading {
            set_text(
                c.main,
                17,
                if v.phase == Phase::Idle {
                    "Модели загружены · можно диктовать"
                } else {
                    ""
                },
            );
        }
        set_text(c.port, 21, &v.port_status);
        set_text(c.result, 30, &v.recovery_reason);
        set_text(c.result, 302, &v.recognized_text.replace('\n', "\r\n"));
        EnableWindow(GetDlgItem(c.port, RELEASE), if v.port_busy { 0 } else { 1 });
        EnableWindow(
            GetDlgItem(c.port, STOP_PROCESS),
            if v.port_busy { 0 } else { 1 },
        );
        set_text(c.error, 40, &v.error_title);
        set_text(c.error, 41, &v.error_text);
        for hwnd in [c.main, c.port, c.overlay, c.result, c.error] {
            InvalidateRect(hwnd, null(), 0);
        }
    }
}

unsafe fn effect(
    effect: Effect,
    controller: &mut Controller,
    runtime: &mut runtime::Runtime,
) -> bool {
    unsafe {
        let c = context();
        match effect {
            Effect::ApplySettings(candidate) => {
                let mut view = controller.view.clone();
                view.settings = candidate.clone();
                if !register_shortcuts(&view) {
                    register_shortcuts(&controller.view);
                    enqueue(Command::SettingsFailed(
                        "Это сочетание занято Windows или другой программой. Выберите другое."
                            .into(),
                    ));
                } else if let Err(error) = storage::save(&candidate) {
                    register_shortcuts(&controller.view);
                    enqueue(Command::SettingsFailed(format!(
                        "Не удалось сохранить настройки: {error}"
                    )));
                } else {
                    enqueue(Command::SettingsSaved(candidate));
                }
            }
            Effect::StartRecording => runtime.start(),
            Effect::FinishRecording => runtime.finish(),
            Effect::CancelRecording => runtime.cancel(),
            Effect::FinishStream => runtime.finish_stream(),
            Effect::PasteText | Effect::CopyText => runtime.prepare_paste(),
            Effect::LoadModels => runtime.load_models(),
            Effect::ReleasePort(port) => runtime.release_port(port),
            Effect::StopProcess(name) => runtime.stop_process(name),
            Effect::SearchProcesses(query) => runtime.suggest(query),
            Effect::UpdateSuggestions { query, items } => update_suggestions(query, items),
            Effect::RefreshSuggestions => {
                runtime.suggest(get_text(GetDlgItem(c.port, PROCESS_EDIT)))
            }
            Effect::ShowSettings => {
                if IsWindowVisible(c.error) != 0 {
                    show(c.error);
                } else if IsWindowVisible(c.result) != 0 {
                    show(c.result);
                } else {
                    show(c.main);
                }
            }
            Effect::ShowPort => {
                show(c.port);
                SetFocus(GetDlgItem(c.port, PORT_EDIT));
                runtime.suggest(get_text(GetDlgItem(c.port, PROCESS_EDIT)));
            }
            Effect::HidePort => {
                ShowWindow(c.port, SW_HIDE);
            }
            Effect::HideWindows => {
                ShowWindow(c.main, SW_HIDE);
                ShowWindow(c.port, SW_HIDE);
            }
            Effect::ShowOverlay => {
                CONTEXT.with(|c| {
                    c.borrow_mut().anchor =
                        runtime.target.as_ref().and_then(|target| target.anchor())
                });
                show_overlay();
            }
            Effect::HideOverlay => {
                ShowWindow(c.overlay, SW_HIDE);
            }
            Effect::ShowRecovery => {
                EnableWindow(c.main, 0);
                show(c.result);
                SetFocus(GetDlgItem(c.result, 302));
            }
            Effect::ShowError => {
                EnableWindow(c.main, 0);
                EnableWindow(c.port, 0);
                show(c.error);
                SetFocus(GetDlgItem(c.error, CLOSE));
            }
            Effect::HideDialog => {
                ShowWindow(c.error, SW_HIDE);
                ShowWindow(c.result, SW_HIDE);
                EnableWindow(c.main, 1);
                EnableWindow(c.port, 1);
            }
            Effect::Quit => return false,
        }
        true
    }
}

unsafe fn tray(action: u32) {
    unsafe {
        let mut data: NOTIFYICONDATAW = zeroed();
        data.cbSize = size_of::<NOTIFYICONDATAW>() as u32;
        data.hWnd = context().main;
        data.uID = 1;
        data.uFlags = NIF_ICON | NIF_MESSAGE | NIF_TIP;
        data.hIcon = context().small_icon;
        data.uCallbackMessage = TRAY_MSG;
        let tip = wide("Giga Dictation · VoxLock + GigaAM-v4 RNNT");
        data.szTip[..tip.len()].copy_from_slice(&tip);
        Shell_NotifyIconW(action, &data);
    }
}

pub fn run() -> Result<(), String> {
    // SAFETY: all native resources and window callbacks live on this one UI thread.
    unsafe {
        let _ = windows::Win32::System::Com::CoInitializeEx(
            None,
            windows::Win32::System::Com::COINIT_APARTMENTTHREADED,
        );
        SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
        // All our windows share one class. Find the main window explicitly,
        // rather than accidentally restoring a hidden result/error dialog.
        let mut existing = null_mut();
        let mut modal = null_mut();
        let mut candidate = null_mut();
        loop {
            candidate = FindWindowExW(
                null_mut(),
                candidate,
                wide("GigaDictationRustUI").as_ptr(),
                null(),
            );
            if candidate.is_null() {
                break;
            }
            let kind = GetWindowLongPtrW(candidate, GWLP_USERDATA);
            if kind == MAIN_KIND {
                existing = candidate;
            }
            if matches!(kind, RESULT_KIND | ERROR_KIND) && IsWindowVisible(candidate) != 0 {
                modal = candidate;
            }
        }
        if !existing.is_null() {
            show(if !modal.is_null() { modal } else { existing });
            return Ok(());
        }
        let scale = GetDpiForSystem() as f32 / 96.0;
        let icon = ui::surface::app_icon(GetSystemMetricsForDpi(SM_CXICON, (96.0 * scale) as u32));
        let small_icon =
            ui::surface::app_icon(GetSystemMetricsForDpi(SM_CXSMICON, (96.0 * scale) as u32));
        CONTEXT.with(|c| {
            *c.borrow_mut() = Context {
                scale,
                normal: font((14.0 * scale).round() as i32, FW_NORMAL),
                small: font((12.0 * scale).round() as i32, FW_NORMAL),
                title: font((24.0 * scale).round() as i32, FW_SEMIBOLD),
                background: CreateSolidBrush(color(ui::BG)),
                field: CreateSolidBrush(color(ui::FIELD)),
                icon,
                small_icon,
                overlay_dpi: (96.0 * scale) as u32,
                ..Context::default()
            }
        });
        let class = WNDCLASSW {
            style: CS_HREDRAW | CS_VREDRAW,
            lpfnWndProc: Some(window_proc),
            hInstance: GetModuleHandleW(null()),
            hIcon: icon,
            hCursor: LoadCursorW(null_mut(), IDC_ARROW),
            lpszClassName: null(),
            ..zeroed()
        };
        // Keep class name allocation alive across RegisterClassW.
        let class_name = wide("GigaDictationRustUI");
        let class = WNDCLASSW {
            lpszClassName: class_name.as_ptr(),
            ..class
        };
        if RegisterClassW(&class) == 0 {
            return Err(format!("RegisterClassW failed: {}", GetLastError()));
        }
        create_ui()?;
        let mut controller = Controller::new(storage::load());
        let mut runtime = runtime::Runtime::new();
        runtime.load_models();
        SetTimer(context().main, 10, 80, None);
        publish(&controller);
        if !register_shortcuts(&controller.view) {
            message("Одна из горячих клавиш занята. Выберите другое сочетание в настройках.");
        }
        tray(NIM_ADD);
        show(context().main);
        let keyboard_hook = SetWindowsHookExW(
            WH_KEYBOARD_LL,
            Some(dictation_keyboard),
            GetModuleHandleW(null()),
            0,
        );
        if keyboard_hook.is_null() {
            return Err(format!(
                "Не удалось включить завершение по Enter: {}",
                GetLastError()
            ));
        }
        let mut msg: MSG = zeroed();
        let mut running = true;
        while running && GetMessageW(&mut msg, null_mut(), 0, 0) > 0 {
            if !pretranslate(&msg, &controller) {
                let c = context();
                let dialog = [c.error, c.result, c.port, c.main].into_iter().find(|h| {
                    IsWindowVisible(*h) != 0 && (*h == msg.hwnd || IsChild(*h, msg.hwnd) != 0)
                });
                if dialog.is_none_or(|h| IsDialogMessageW(h, &msg) == 0) {
                    TranslateMessage(&msg);
                    DispatchMessageW(&msg);
                }
            }
            runtime.poll(&controller);
            CONTEXT.with(|c| c.borrow_mut().level = runtime.level);
            loop {
                let command = COMMANDS.with(|q| q.borrow_mut().pop_front());
                let Some(command) = command else {
                    break;
                };
                log_command(&command, controller.view.phase);
                let effects = controller.dispatch(command);
                publish(&controller);
                for action in effects {
                    if !effect(action, &mut controller, &mut runtime) {
                        running = false;
                        break;
                    }
                }
                if !running {
                    break;
                }
            }
        }
        UnhookWindowsHookEx(keyboard_hook);
        drop(runtime);
        tray(NIM_DELETE);
        UnregisterHotKey(context().main, 1);
        UnregisterHotKey(context().main, 2);
        let c = context();
        for window in [c.overlay, c.error, c.result, c.port, c.main] {
            DestroyWindow(window);
        }
        for object in [c.normal, c.small, c.title, c.background, c.field] {
            DeleteObject(object);
        }
        DestroyIcon(c.icon);
        DestroyIcon(c.small_icon);
        Ok(())
    }
}
