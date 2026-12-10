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
            let value_read_only = element
                .GetCurrentPatternAs::<IUIAutomationValuePattern>(UIA_ValuePatternId)
                .and_then(|pattern| pattern.CurrentIsReadOnly())
                .ok()
                .map(|value| value.as_bool());
            let text_edit = element
                .GetCurrentPatternAs::<IUIAutomationTextEditPattern>(UIA_TextEditPatternId)
                .is_ok();
            let native_caret = !info.hwndCaret.is_null()
                && (info.hwndCaret == info.hwndFocus
                    || IsChild(info.hwndFocus, info.hwndCaret) != 0);
            if element
                .CurrentIsPassword()
                .is_ok_and(|value| value.as_bool())
                || !element
                    .CurrentIsEnabled()
                    .is_ok_and(|value| value.as_bool())
                || !editable(native_caret, value_read_only, text_edit)
            {
                return Err(
                    "Активного редактируемого поля нет; результат будет в буфере обмена.".into(),
                );
            }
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
                    y: info.rcCaret.bottom + 10,
                };
                ClientToScreen(info.hwndCaret, &mut point);
                return Some(point);
            }
            self.element.CurrentBoundingRectangle().ok().map(|r| POINT {
                x: r.left + 8,
                y: r.top + 34,
            })
        }
    }
    pub fn exists(&self) -> bool {
        unsafe {
            let mut process = 0;
            IsWindow(self.root) != 0
                && IsWindow(self.focus) != 0
                && GetWindowThreadProcessId(self.root, &mut process) != 0
                && process == self.process
        }
    }
    pub fn matches(&self) -> bool {
        unsafe {
            let mut process = 0;
            if IsWindow(self.root) == 0
                || IsWindow(self.focus) == 0
                || GetWindowThreadProcessId(self.root, &mut process) == 0
                || process != self.process
                || GetForegroundWindow() != self.root
            {
                return false;
            }
            self.automation
                .GetFocusedElement()
                .and_then(|current| self.automation.CompareElements(&self.element, &current))
                .is_ok_and(|equal| equal.as_bool())
        }
    }
}

fn editable(native_caret: bool, value_read_only: Option<bool>, text_edit: bool) -> bool {
    value_read_only != Some(true) && (native_caret || value_read_only == Some(false) || text_edit)
}

pub fn modifiers_down() -> bool {
    unsafe {
        [VK_CONTROL, VK_MENU, VK_SHIFT, VK_LWIN, VK_RWIN]
            .into_iter()
            .any(|key| GetAsyncKeyState(key as i32) < 0)
    }
}
/// Unicode input avoids changing the clipboard or triggering Ctrl+V per token.
pub fn type_text(text: &str) -> Result<(), String> {
    unsafe {
        let mut inputs = Vec::new();
        for unit in text.encode_utf16() {
            for flags in [KEYEVENTF_UNICODE, KEYEVENTF_UNICODE | KEYEVENTF_KEYUP] {
                inputs.push(INPUT {
                    r#type: INPUT_KEYBOARD,
                    Anonymous: INPUT_0 {
                        ki: KEYBDINPUT {
                            wScan: unit,
                            dwFlags: flags,
                            ..zeroed()
                        },
                    },
                });
            }
        }
        if !inputs.is_empty()
            && SendInput(
                inputs.len() as u32,
                inputs.as_ptr(),
                size_of::<INPUT>() as i32,
            ) != inputs.len() as u32
        {
            return Err("Windows не разрешила полный ввод. Часть фрагмента могла попасть в поле; проверьте его перед ручным копированием.".into());
        }
        Ok(())
    }
}

pub struct PendingPaste {
    pub deadline: Instant,
    pub final_deadline: Option<Instant>,
}
impl PendingPaste {
    pub fn final_wait_expired(&mut self, now: Instant) -> bool {
        let deadline = self
            .final_deadline
            .get_or_insert(now + std::time::Duration::from_secs(3));
        now >= *deadline
    }
}

#[cfg(test)]
mod tests {
    use super::editable;
    #[test]
    fn final_wait_has_a_fixed_deadline_even_when_modifier_deadline_is_reset() {
        let start = std::time::Instant::now();
        let mut paste = super::PendingPaste {
            deadline: start,
            final_deadline: None,
        };
        assert!(!paste.final_wait_expired(start));
        paste.deadline = start + std::time::Duration::from_secs(100);
        assert!(!paste.final_wait_expired(start + std::time::Duration::from_secs(2)));
        assert!(paste.final_wait_expired(start + std::time::Duration::from_secs(3)));
        assert!(paste.final_wait_expired(start + std::time::Duration::from_secs(10)));
    }

    #[test]
    fn focus_without_editability_is_not_a_typing_destination() {
        assert!(!editable(false, None, false)); // Desktop, button, ordinary window.
        assert!(!editable(true, Some(true), true)); // A readonly field can still have a caret.
        assert!(editable(false, Some(false), false)); // Browser input with no Win32 caret.
        assert!(editable(false, None, true)); // Rich editor with TextEditPattern.
        assert!(editable(true, None, false)); // Native caret, custom editor UIA provider.
    }
}
