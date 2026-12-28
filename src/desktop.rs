use crate::{
    Bus, Event,
    tray::{Action, Tray},
};
use anyhow::{Context, Result, ensure};
use std::cell::RefCell;
use windows::{
    Win32::{
        Foundation::*,
        Graphics::{Dwm::DwmExtendFrameIntoClientArea, Gdi::*},
        System::LibraryLoader::GetModuleHandleW,
        UI::{Controls::MARGINS, HiDpi::GetDpiForWindow, WindowsAndMessaging::*},
    },
    core::{Error, PCWSTR, w},
};

const CLASS: PCWSTR = w!("LivechatOverlay");
// Rythme des contrôles périodiques, premier plan, icône et réponse de la vue.
const WATCH_MS: u32 = 5000;

pub struct Desktop {
    pub overlay: HWND,
    pub config: HWND,
    pub stop: HWND,
    instance: HINSTANCE,
    icon: HICON,
    small: HICON,
}

struct Handler {
    bus: Bus,
    tray: Option<Tray>,
    config: HWND,
    stop: HWND,
}

thread_local! {
    static HANDLER: RefCell<Option<Handler>> = const { RefCell::new(None) };
}

const ICON: &[u8] = include_bytes!("../assets/icon.ico");

/// Choisit dans le fichier .ico l’image de la taille demandée, sinon la suivante plus grande.
fn icon_image(ico: &[u8], wanted: i32) -> Option<(i32, &[u8])> {
    let count = u16::from_le_bytes(ico.get(4..6)?.try_into().ok()?) as usize;
    let (size, entry) = ico
        .get(6..6 + count * 16)?
        .as_chunks::<16>()
        .0
        .iter()
        .map(|entry| {
            (
                if entry[0] == 0 {
                    256
                } else {
                    i32::from(entry[0])
                },
                entry,
            )
        })
        .min_by_key(|(size, _)| (*size < wanted, (size - wanted).abs()))?;
    let field = |i: usize| Some(u32::from_le_bytes(entry[i..i + 4].try_into().ok()?) as usize);
    let start = field(12)?;
    Some((size, ico.get(start..start + field(8)?)?))
}

fn load_icon(size: i32) -> Result<HICON> {
    let (_, image) = icon_image(ICON, size).context("Icône illisible")?;
    Ok(unsafe { CreateIconFromResourceEx(image, true, 0x30000, size, size, LR_DEFAULTCOLOR)? })
}

fn primary() -> Result<MONITORINFO> {
    let mut info = MONITORINFO {
        cbSize: size_of::<MONITORINFO>() as u32,
        ..Default::default()
    };
    unsafe {
        let monitor = MonitorFromPoint(POINT::default(), MONITOR_DEFAULTTOPRIMARY);
        GetMonitorInfoW(monitor, &mut info).ok()?;
    }
    Ok(info)
}

impl Desktop {
    pub fn new(bus: Bus, test: bool) -> Result<Self> {
        unsafe {
            let instance = GetModuleHandleW(None)?.into();
            let cursor = LoadCursorW(None, IDC_ARROW)?;
            let icon = load_icon(GetSystemMetrics(SM_CXICON))?;
            let small = match load_icon(GetSystemMetrics(SM_CXSMICON)) {
                Ok(small) => small,
                Err(error) => {
                    let _ = DestroyIcon(icon);
                    return Err(error);
                }
            };
            let class = WNDCLASSEXW {
                cbSize: size_of::<WNDCLASSEXW>() as u32,
                hIconSm: small,
                lpfnWndProc: Some(window_proc),
                hInstance: instance,
                hIcon: icon,
                hCursor: cursor,
                lpszClassName: CLASS,
                ..Default::default()
            };
            if RegisterClassExW(&class) == 0 {
                let error = Error::from_thread();
                let _ = DestroyIcon(icon);
                let _ = DestroyIcon(small);
                return Err(error.into());
            }
            let mut desktop = Self {
                overlay: HWND::default(),
                config: HWND::default(),
                stop: HWND::default(),
                instance,
                icon,
                small,
            };
            let monitor = primary()?;
            let screen = monitor.rcMonitor;
            let popup = WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE | WS_EX_TOPMOST;
            desktop.overlay = CreateWindowExW(
                popup | WS_EX_LAYERED | WS_EX_TRANSPARENT,
                CLASS,
                w!("Livechat Overlay"),
                WS_POPUP,
                0,
                0,
                screen.right,
                screen.bottom,
                None,
                None,
                Some(instance),
                None,
            )?;
            SetLayeredWindowAttributes(desktop.overlay, COLORREF(0), 255, LWA_ALPHA)?;
            let glass = MARGINS {
                cxLeftWidth: -1,
                ..Default::default()
            };
            DwmExtendFrameIntoClientArea(desktop.overlay, &glass)?;

            let work = monitor.rcWork;
            let dpi = GetDpiForWindow(desktop.overlay) as i32;
            let width = (900 * dpi / 96).min(work.right - work.left);
            let height = (820 * dpi / 96).min(work.bottom - work.top);
            desktop.config = CreateWindowExW(
                WINDOW_EX_STYLE::default(),
                CLASS,
                w!("Configuration — Livechat Overlay"),
                WS_OVERLAPPEDWINDOW,
                (work.left + work.right - width) / 2,
                (work.top + work.bottom - height) / 2,
                width,
                height,
                None,
                None,
                Some(instance),
                None,
            )?;
            desktop.stop = CreateWindowExW(
                popup,
                CLASS,
                w!("Arrêter le média"),
                WS_POPUP,
                0,
                0,
                1,
                1,
                Some(desktop.overlay),
                None,
                Some(instance),
                None,
            )?;
            let tray = if test {
                None
            } else {
                Some(Tray::new(desktop.config, small)?)
            };
            HANDLER.set(Some(Handler {
                bus,
                tray,
                config: desktop.config,
                stop: desktop.stop,
            }));
            if SetTimer(Some(desktop.overlay), 1, WATCH_MS, None) == 0 {
                return Err(Error::from_thread().into());
            }
            Ok(desktop)
        }
    }

    pub fn show_overlay(&self) -> Result<()> {
        let screen = primary()?.rcMonitor;
        unsafe {
            SetWindowPos(
                self.overlay,
                Some(HWND_TOPMOST),
                0,
                0,
                screen.right,
                screen.bottom,
                SWP_NOACTIVATE | SWP_SHOWWINDOW,
            )?;
        }
        Ok(())
    }

    /// Repasse devant les fenêtres devenues prioritaires depuis, sans prendre le focus.
    pub fn raise(&self) {
        // La croix en dernier, pour rester cliquable au-dessus de l’overlay.
        for hwnd in [self.overlay, self.stop] {
            unsafe {
                if IsWindowVisible(hwnd).as_bool() {
                    let _ = SetWindowPos(
                        hwnd,
                        Some(HWND_TOPMOST),
                        0,
                        0,
                        0,
                        0,
                        SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE,
                    );
                }
            }
        }
    }

    pub fn open_settings(&self) {
        unsafe {
            let show = if IsIconic(self.config).as_bool() {
                SW_RESTORE
            } else {
                SW_SHOW
            };
            let _ = ShowWindow(self.config, show);
            let _ = SetForegroundWindow(self.config);
        }
    }

    pub fn show_stop(&self, x: f64, y: f64) -> Result<()> {
        ensure!(
            x.is_finite() && y.is_finite(),
            "Coordonnées de fermeture invalides"
        );
        let screen = primary()?.rcMonitor;
        unsafe {
            let dpi = GetDpiForWindow(self.overlay);
            let (left, top, size) = stop_bounds(x, y, dpi, screen);
            let region = CreateRoundRectRgn(0, 0, size + 1, size + 1, size / 2, size / 2);
            ensure!(!region.is_invalid(), "Création du bouton impossible");
            if SetWindowRgn(self.stop, Some(region), true) == 0 {
                let _ = DeleteObject(region.into());
                anyhow::bail!("Découpage du bouton impossible");
            }
            SetWindowPos(
                self.stop,
                Some(HWND_TOPMOST),
                left,
                top,
                size,
                size,
                SWP_NOACTIVATE | SWP_SHOWWINDOW,
            )?;
        }
        Ok(())
    }

    pub fn hide_stop(&self) {
        unsafe {
            let _ = ShowWindow(self.stop, SW_HIDE);
        }
    }

    pub fn hide_settings(&self) {
        unsafe {
            let _ = ShowWindow(self.config, SW_HIDE);
        }
    }
}

impl Drop for Desktop {
    fn drop(&mut self) {
        drop(HANDLER.take());
        unsafe {
            for hwnd in [self.stop, self.config, self.overlay] {
                if !hwnd.is_invalid() {
                    let _ = DestroyWindow(hwnd);
                }
            }
            let _ = UnregisterClassW(CLASS, Some(self.instance));
            let _ = DestroyIcon(self.icon);
            let _ = DestroyIcon(self.small);
        }
    }
}

fn stop_bounds(x: f64, y: f64, dpi: u32, screen: RECT) -> (i32, i32, i32) {
    let px = |dip: f64| (dip * f64::from(dpi) / 96.0).round() as i32;
    let size = px(32.0);
    let fit = |dip, limit: i32| px(dip).clamp(0, (limit - size).max(0));
    (fit(x, screen.right), fit(y, screen.bottom), size)
}

fn paint_stop(hwnd: HWND) {
    unsafe {
        let mut paint = PAINTSTRUCT::default();
        let dc = BeginPaint(hwnd, &mut paint);
        SetDCBrushColor(dc, COLORREF(0x302017));
        FillRect(dc, &paint.rcPaint, HBRUSH(GetStockObject(DC_BRUSH).0));
        let mut rect = RECT::default();
        if GetClientRect(hwnd, &mut rect).is_ok() {
            let start = rect.right * 5 / 16;
            let end = rect.right - start;
            let pen = CreatePen(PS_SOLID, rect.right / 16, COLORREF(0xffffff));
            let old = SelectObject(dc, pen.into());
            let _ = MoveToEx(dc, start, start, None);
            let _ = LineTo(dc, end, end);
            let _ = MoveToEx(dc, start, end, None);
            let _ = LineTo(dc, end, start);
            SelectObject(dc, old);
            let _ = DeleteObject(pen.into());
        }
        let _ = EndPaint(hwnd, &paint);
    }
}

unsafe extern "system" fn window_proc(hwnd: HWND, msg: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    let handled = HANDLER.with_borrow(|slot| {
        let Some(handler) = slot else { return false };
        if hwnd == handler.config {
            if let Some(action) = handler.tray.as_ref().and_then(|tray| tray.event(msg, w, l)) {
                handler.bus.send(Event::Action(action));
            } else {
                match msg {
                    WM_CLOSE => unsafe {
                        let _ = ShowWindow(hwnd, SW_HIDE);
                    },
                    WM_MOVE | WM_SIZE | WM_SHOWWINDOW => handler.bus.send(Event::Resize),
                    WM_DPICHANGED if l.0 != 0 => unsafe {
                        let r = *(l.0 as *const RECT);
                        let _ = SetWindowPos(
                            hwnd,
                            None,
                            r.left,
                            r.top,
                            r.right - r.left,
                            r.bottom - r.top,
                            SWP_NOZORDER | SWP_NOACTIVATE,
                        );
                    },
                    _ => return false,
                }
            }
        } else if hwnd == handler.stop {
            match msg {
                WM_PAINT => paint_stop(hwnd),
                WM_LBUTTONUP | WM_CLOSE => handler.bus.send(Event::Action(Action::Stop)),
                WM_SETCURSOR => unsafe {
                    SetCursor(LoadCursorW(None, IDC_HAND).ok());
                },
                _ => return false,
            }
        } else {
            match msg {
                WM_DISPLAYCHANGE | WM_DPICHANGED => handler.bus.send(Event::Screen),
                WM_TIMER => {
                    if let Some(tray) = &handler.tray {
                        tray.ensure_icon();
                    }
                    handler.bus.send(Event::Watch);
                }
                WM_CLOSE => (),
                _ => return false,
            }
        }
        true
    });
    if handled {
        LRESULT(isize::from(msg == WM_SETCURSOR))
    } else {
        unsafe { DefWindowProcW(hwnd, msg, w, l) }
    }
}

#[test]
fn icon_has_an_image_for_each_scale() -> Result<()> {
    for (wanted, found) in [
        (16, 16),
        (20, 20),
        (28, 32),
        (32, 32),
        (56, 64),
        (96, 256),
        (512, 256),
    ] {
        assert_eq!(icon_image(ICON, wanted).map(|(size, _)| size), Some(found));
        unsafe { DestroyIcon(load_icon(wanted)?)? };
    }
    assert!(icon_image(&ICON[..50], 16).is_none());
    Ok(())
}

#[test]
fn stop_button_scales_and_stays_on_screen() {
    let screen = RECT {
        right: 1920,
        bottom: 1080,
        ..Default::default()
    };
    assert_eq!(stop_bounds(50.5, 120.0, 120, screen), (63, 150, 40));
    assert_eq!(stop_bounds(2000.0, -30.0, 144, screen), (1872, 0, 48));
    assert_eq!(stop_bounds(0.0, 1080.0, 96, screen), (0, 1048, 32));
}
