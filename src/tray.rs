//! Значок в трее (только Windows). Окно консоли прячется, программа остаётся в трее;
//! выйти можно через меню значка. На других системах — просто ожидание сигнала выхода.

use std::sync::mpsc::Receiver;

#[cfg(not(windows))]
pub fn run(_panel_url: &str, rx: &Receiver<()>) {
    let _ = rx.recv();
}

#[cfg(windows)]
pub fn run(panel_url: &str, rx: &Receiver<()>) {
    use std::time::Duration;
    use tray_icon::menu::{Menu, MenuEvent, MenuItem};
    use tray_icon::{Icon, TrayIconBuilder, TrayIconEvent};
    use windows_sys::Win32::System::Console::GetConsoleWindow;
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        DispatchMessageW, MSG, PM_REMOVE, PeekMessageW, SW_HIDE, SW_SHOW, ShowWindow, TranslateMessage,
    };

    // Значок 32×32: тёмный круг с яркой точкой, рисуется кодом, чтобы не нужен был файл.
    let mut rgba = Vec::with_capacity(32 * 32 * 4);
    for y in 0..32i32 {
        for x in 0..32i32 {
            let d = (x - 16) * (x - 16) + (y - 16) * (y - 16);
            let px: [u8; 4] = if d <= 6 * 6 {
                [255, 140, 0, 255]
            } else if d <= 15 * 15 {
                [40, 44, 52, 255]
            } else {
                [0, 0, 0, 0]
            };
            rgba.extend_from_slice(&px);
        }
    }
    let menu = Menu::new();
    let open = MenuItem::new("Открыть панель управления", true, None);
    let console = MenuItem::new("Показать / скрыть консоль", true, None);
    let quit = MenuItem::new("Выход (остановить всё)", true, None);
    let built = Icon::from_rgba(rgba, 32, 32)
        .map_err(|e| e.to_string())
        .and_then(|icon| {
            menu.append(&open).map_err(|e| e.to_string())?;
            menu.append(&console).map_err(|e| e.to_string())?;
            menu.append(&quit).map_err(|e| e.to_string())?;
            TrayIconBuilder::new()
                .with_menu(Box::new(menu))
                .with_tooltip("rxampp — работает")
                .with_icon(icon)
                .build()
                .map_err(|e| e.to_string())
        });
    let _tray = match built {
        Ok(t) => t,
        Err(e) => {
            // без значка прятать консоль нельзя — иначе программу будет нечем закрыть
            println!("  Значок в трее создать не удалось ({e}) — работаю как обычно, Ctrl+C завершает.");
            let _ = rx.recv();
            return;
        }
    };
    let hwnd = unsafe { GetConsoleWindow() };
    let mut visible = true;
    let mut set_console = |show: bool, visible: &mut bool| {
        if !hwnd.is_null() {
            unsafe { ShowWindow(hwnd, if show { SW_SHOW } else { SW_HIDE }) };
            *visible = show;
        }
    };
    println!("  Окно можно закрыть кнопкой «Закрыть»: rxampp свернётся в трей (значок рядом с часами).");
    set_console(false, &mut visible);

    loop {
        // сообщения окон нужны, чтобы значок и меню жили
        unsafe {
            let mut msg: MSG = std::mem::zeroed();
            while PeekMessageW(&mut msg, std::ptr::null_mut(), 0, 0, PM_REMOVE) != 0 {
                TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
        }
        while let Ok(ev) = MenuEvent::receiver().try_recv() {
            if ev.id == *open.id() {
                crate::open_browser(panel_url);
            } else if ev.id == *console.id() {
                let show = !visible;
                set_console(show, &mut visible);
            } else if ev.id == *quit.id() {
                set_console(true, &mut visible);
                return;
            }
        }
        while let Ok(ev) = TrayIconEvent::receiver().try_recv() {
            if let TrayIconEvent::DoubleClick { .. } = ev {
                crate::open_browser(panel_url);
            }
        }
        if rx.recv_timeout(Duration::from_millis(60)).is_ok() {
            set_console(true, &mut visible);
            return;
        }
    }
}
