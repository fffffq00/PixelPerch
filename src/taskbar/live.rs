//! Full-size, click-through previews for a window under a dock preview.

use windows::Win32::Foundation::{COLORREF, HWND, RECT};
use windows::Win32::Graphics::Dwm::{
    DWM_THUMBNAIL_PROPERTIES, DWM_TNP_OPACITY, DWM_TNP_RECTDESTINATION,
    DWM_TNP_SOURCECLIENTAREAONLY, DWM_TNP_VISIBLE, DWMWA_EXTENDED_FRAME_BOUNDS,
    DwmGetWindowAttribute, DwmQueryThumbnailSourceSize, DwmRegisterThumbnail,
    DwmUnregisterThumbnail, DwmUpdateThumbnailProperties,
};
use windows::Win32::Graphics::Gdi::{
    GetMonitorInfoW, MONITOR_DEFAULTTONEAREST, MONITORINFO, MonitorFromWindow,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DestroyWindow, GetWindowPlacement, GetWindowRect, HWND_TOPMOST, IsIconic,
    LWA_ALPHA, SS_BLACKRECT, SWP_HIDEWINDOW, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE, SWP_NOZORDER,
    SWP_SHOWWINDOW, SetLayeredWindowAttributes, SetWindowPos, WINDOWPLACEMENT,
    WPF_RESTORETOMAXIMIZED, WS_EX_LAYERED, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW, WS_EX_TOPMOST,
    WS_EX_TRANSPARENT, WS_POPUP,
};
use windows::core::{BOOL, Result, w};

use crate::layout::RectI;
use crate::log;

const DIM_ALPHA: u8 = 164;
const NO_MOVE_OR_SIZE: windows::Win32::UI::WindowsAndMessaging::SET_WINDOW_POS_FLAGS =
    SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE;

struct Thumbnail(isize);

impl Thumbnail {
    fn new(destination: HWND, source: HWND) -> Option<Self> {
        let thumb = Self(unsafe { DwmRegisterThumbnail(destination, source) }.ok()?);
        let size = unsafe { DwmQueryThumbnailSourceSize(thumb.0) }.ok()?;
        (size.cx > 0 && size.cy > 0).then_some(thumb)
    }

    fn place(&self, width: i32, height: i32) -> Result<()> {
        let props = DWM_THUMBNAIL_PROPERTIES {
            dwFlags: DWM_TNP_RECTDESTINATION
                | DWM_TNP_VISIBLE
                | DWM_TNP_OPACITY
                | DWM_TNP_SOURCECLIENTAREAONLY,
            rcDestination: RECT {
                left: 0,
                top: 0,
                right: width,
                bottom: height,
            },
            opacity: 255,
            fVisible: BOOL(1),
            fSourceClientAreaOnly: BOOL(0),
            ..Default::default()
        };
        unsafe { DwmUpdateThumbnailProperties(self.0, &props) }
    }
}

impl Drop for Thumbnail {
    fn drop(&mut self) {
        unsafe {
            let _ = DwmUnregisterThumbnail(self.0);
        }
    }
}

/// A dim layer and a live thumbnail, kept separate so the picture stays clear.
pub(super) struct LivePreview {
    backdrop: HWND,
    picture: HWND,
    thumb: Option<Thumbnail>,
    source: Option<isize>,
}

impl LivePreview {
    pub fn new() -> Result<Self> {
        let ex =
            WS_EX_LAYERED | WS_EX_TRANSPARENT | WS_EX_NOACTIVATE | WS_EX_TOOLWINDOW | WS_EX_TOPMOST;
        let make = || unsafe {
            CreateWindowExW(
                ex,
                w!("STATIC"),
                w!(""),
                WS_POPUP | SS_BLACKRECT,
                0,
                0,
                1,
                1,
                None,
                None,
                None,
                None,
            )
        };
        let backdrop = make()?;
        if let Err(e) =
            unsafe { SetLayeredWindowAttributes(backdrop, COLORREF(0), DIM_ALPHA, LWA_ALPHA) }
        {
            unsafe {
                let _ = DestroyWindow(backdrop);
            }
            return Err(e);
        }
        let picture = match make() {
            Ok(hwnd) => hwnd,
            Err(e) => {
                unsafe {
                    let _ = DestroyWindow(backdrop);
                }
                return Err(e);
            }
        };
        if let Err(e) = unsafe { SetLayeredWindowAttributes(picture, COLORREF(0), 255, LWA_ALPHA) }
        {
            unsafe {
                let _ = DestroyWindow(picture);
                let _ = DestroyWindow(backdrop);
            }
            return Err(e);
        }
        Ok(Self {
            backdrop,
            picture,
            thumb: None,
            source: None,
        })
    }

    /// Shows `source` without changing the foreground window or taking input.
    pub fn show(&mut self, source: HWND, dock: HWND, popup: HWND) -> bool {
        let Some((bounds, monitor)) = window_bounds(source) else {
            self.hide();
            return false;
        };
        let Some(size) = valid_size(bounds) else {
            self.hide();
            return false;
        };

        let mut next = if self.source == Some(source.0 as isize) {
            None
        } else {
            let Some(thumb) = Thumbnail::new(self.picture, source) else {
                self.hide();
                return false;
            };
            Some(thumb)
        };
        let thumb = next
            .as_ref()
            .or(self.thumb.as_ref())
            .expect("a new thumbnail was registered");
        if let Err(e) = thumb.place(size.0, size.1) {
            log::debug(&format!("taskbar live preview failed: {e}"));
            self.hide();
            return false;
        }

        let show = SWP_SHOWWINDOW | SWP_NOACTIVATE;
        let position = unsafe {
            SetWindowPos(
                self.picture,
                Some(HWND_TOPMOST),
                bounds.left,
                bounds.top,
                size.0,
                size.1,
                show,
            )
            .and_then(|_| {
                SetWindowPos(
                    self.backdrop,
                    Some(HWND_TOPMOST),
                    monitor.left,
                    monitor.top,
                    monitor.width(),
                    monitor.height(),
                    show,
                )
            })
            .and_then(|_| {
                SetWindowPos(
                    self.backdrop,
                    Some(self.picture),
                    monitor.left,
                    monitor.top,
                    monitor.width(),
                    monitor.height(),
                    show,
                )
            })
            .and_then(|_| SetWindowPos(popup, Some(HWND_TOPMOST), 0, 0, 0, 0, NO_MOVE_OR_SIZE))
            .and_then(|_| SetWindowPos(dock, Some(HWND_TOPMOST), 0, 0, 0, 0, NO_MOVE_OR_SIZE))
        };
        if let Err(e) = position {
            log::debug(&format!("taskbar live preview placement failed: {e}"));
            self.hide();
            return false;
        }
        if let Some(thumb) = next.take() {
            self.thumb = Some(thumb);
        }
        self.source = Some(source.0 as isize);
        true
    }

    pub fn shows(&self, source: isize) -> bool {
        self.source == Some(source)
    }

    pub fn hide(&mut self) {
        self.source = None;
        self.thumb = None;
        let hide = SWP_HIDEWINDOW | SWP_NOMOVE | SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE;
        for hwnd in [self.picture, self.backdrop] {
            if let Err(e) = unsafe { SetWindowPos(hwnd, None, 0, 0, 0, 0, hide) } {
                log::debug(&format!("taskbar live preview hide failed: {e}"));
            }
        }
    }
}

impl Drop for LivePreview {
    fn drop(&mut self) {
        self.hide();
        unsafe {
            let _ = DestroyWindow(self.picture);
            let _ = DestroyWindow(self.backdrop);
        }
    }
}

/// The window frame and its monitor, both in screen pixels.
fn window_bounds(hwnd: HWND) -> Option<(RectI, RectI)> {
    let monitor = unsafe { MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST) };
    let mut info = MONITORINFO {
        cbSize: size_of::<MONITORINFO>() as u32,
        ..Default::default()
    };
    if monitor.is_invalid() || !unsafe { GetMonitorInfoW(monitor, &mut info) }.as_bool() {
        return None;
    }
    let screen = rect(info.rcMonitor);
    let bounds = if unsafe { IsIconic(hwnd) }.as_bool() {
        let mut placement = WINDOWPLACEMENT {
            length: size_of::<WINDOWPLACEMENT>() as u32,
            ..Default::default()
        };
        unsafe { GetWindowPlacement(hwnd, &mut placement) }.ok()?;
        if placement.flags.contains(WPF_RESTORETOMAXIMIZED) {
            rect(info.rcWork)
        } else {
            // A minimized window's normal position is relative to its work area.
            let r = placement.rcNormalPosition;
            RectI {
                left: info.rcWork.left.saturating_add(r.left),
                top: info.rcWork.top.saturating_add(r.top),
                right: info.rcWork.left.saturating_add(r.right),
                bottom: info.rcWork.top.saturating_add(r.bottom),
            }
        }
    } else {
        let mut frame = RECT::default();
        if unsafe {
            DwmGetWindowAttribute(
                hwnd,
                DWMWA_EXTENDED_FRAME_BOUNDS,
                (&mut frame as *mut RECT).cast(),
                size_of::<RECT>() as u32,
            )
        }
        .is_ok()
        {
            rect(frame)
        } else {
            let mut fallback = RECT::default();
            unsafe { GetWindowRect(hwnd, &mut fallback) }.ok()?;
            rect(fallback)
        }
    };
    valid_size(bounds).map(|_| (bounds, screen))
}

fn rect(r: RECT) -> RectI {
    RectI {
        left: r.left,
        top: r.top,
        right: r.right,
        bottom: r.bottom,
    }
}

fn valid_size(r: RectI) -> Option<(i32, i32)> {
    let (width, height) = (r.width(), r.height());
    (width > 0 && height > 0).then_some((width, height))
}
