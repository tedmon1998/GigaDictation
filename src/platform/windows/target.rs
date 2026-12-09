//! A saved field, not the mouse location. UI Automation identifies browser fields.
use std::{
    mem::{size_of, zeroed},
    ptr::null_mut,
    time::Instant,
};
use windows::Win32::{System::Com::*, UI::Accessibility::*};
use windows_sys::Win32::{
    Foundation::*,
    Graphics::Gdi::ClientToScreen,
    UI::{Input::KeyboardAndMouse::*, WindowsAndMessaging::*},
};

pub struct Target {
    root: HWND,
    process: u32,
    focus: HWND,
    automation: IUIAutomation,
    element: IUIAutomationElement,
}
impl Target {
    pub fn capture() -> Result<Self, String> {
        unsafe {
            let root = GetForegroundWindow();
            let mut process = 0;
            let thread = GetWindowThreadProcessId(root, &mut process);
            if root.is_null() || process == std::process::id() {
                return Err(
                    "Поставьте курсор в текстовое поле другого приложения и нажмите сочетание."
                        .into(),
                );
            }
            let mut info: GUITHREADINFO = zeroed();
            info.cbSize = size_of::<GUITHREADINFO>() as u32;
            if GetGUIThreadInfo(thread, &mut info) == 0 || info.hwndFocus.is_null() {
                return Err(
                    "Не удалось определить поле ввода. Кликните внутри него и повторите.".into(),
                );
            }
            let automation: IUIAutomation =
                CoCreateInstance(&CUIAutomation, None, CLSCTX_INPROC_SERVER)
                    .map_err(|e| e.to_string())?;
            let element = automation
                .GetFocusedElement()
                .map_err(|e| format!("Не удалось запомнить поле: {e}"))?;
            Ok(Self {
                root,
                process,
                focus: info.hwndFocus,
                automation,
                element,
            })
        }
    }
    pub fn anchor(&self) -> Option<POINT> {
        unsafe {
            let thread = GetWindowThreadProcessId(self.root, null_mut());
            let mut info: GUITHREADINFO = zeroed();
            info.cbSize = size_of::<GUITHREADINFO>() as u32;
            if GetGUIThreadInfo(thread, &mut info) != 0 && !info.hwndCaret.is_null() {
                let mut point = POINT {
                    x: info.rcCaret.right + 8,
                    y: info.rcCaret.top,
                };
                ClientToScreen(info.hwndCaret, &mut point);
                return Some(point);
            }
            self.element.CurrentBoundingRectangle().ok().map(|r| POINT {
                x: r.left + 8,
                y: r.top + 8,
            })
        }
    }
    pub fn restore(&self) -> Result<(), String> {
        unsafe {
            let mut process = 0;
            if IsWindow(self.root) == 0
                || IsWindow(self.focus) == 0
                || GetWindowThreadProcessId(self.root, &mut process) == 0
                || process != self.process
            {
                return Err("Исходное поле закрыто. Скопируйте текст вручную.".into());
            }
            if IsIconic(self.root) != 0 {
                ShowWindow(self.root, SW_RESTORE);
            }
            if SetForegroundWindow(self.root) == 0 {
                return Err(
                    "Не удалось вернуть фокус в исходное окно. Скопируйте текст вручную.".into(),
                );
            }
            self.element
                .SetFocus()
                .map_err(|_| "Исходное поле недоступно. Скопируйте текст вручную.".into())
        }
    }
    pub fn matches(&self) -> bool {
        unsafe {
            if GetForegroundWindow() != self.root {
                return false;
            }
            self.automation
                .GetFocusedElement()
                .and_then(|current| self.automation.CompareElements(&self.element, &current))
                .is_ok_and(|equal| equal.as_bool())
        }
    }
}

pub fn modifiers_down() -> bool {
    unsafe {
        [VK_CONTROL, VK_MENU, VK_SHIFT, VK_LWIN, VK_RWIN]
            .into_iter()
            .any(|key| GetAsyncKeyState(key as i32) < 0)
    }
}
pub fn paste() -> Result<(), String> {
    unsafe {
        let keys = [
            (VK_CONTROL, 0),
            (0x56, 0),
            (0x56, KEYEVENTF_KEYUP),
            (VK_CONTROL, KEYEVENTF_KEYUP),
        ];
        let inputs: Vec<INPUT> = keys
            .into_iter()
            .map(|(key, flags)| INPUT {
                r#type: INPUT_KEYBOARD,
                Anonymous: INPUT_0 {
                    ki: KEYBDINPUT {
                        wVk: key,
                        wScan: 0,
                        dwFlags: flags,
                        time: 0,
                        dwExtraInfo: 0,
                    },
                },
            })
            .collect();
        if SendInput(
            inputs.len() as u32,
            inputs.as_ptr(),
            size_of::<INPUT>() as i32,
        ) != inputs.len() as u32
        {
            let releases = [inputs[2], inputs[3]];
            SendInput(2, releases.as_ptr(), size_of::<INPUT>() as i32);
            return Err(
                "Windows не разрешила вставку. Скопируйте текст из окна результата.".into(),
            );
        }
        Ok(())
    }
}

pub struct PendingPaste {
    pub deadline: Instant,
    pub restored_at: Option<Instant>,
}
