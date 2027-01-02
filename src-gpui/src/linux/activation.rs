//! Plasma Wayland and X11 keep-above requests.

pub(crate) fn install(_hwnd: isize) {}
pub(crate) fn focus(_hwnd: isize) {}
pub(crate) fn keep_on_top(hwnd: isize, on: bool) -> Result<(), std::io::Error> {
    if hwnd == -1 {
        return argus_core::linux::windows::plasma_top(on);
    }
    set_x11_state(hwnd, on, b"_NET_WM_STATE_ABOVE", None)
}

pub(crate) fn hide_widget_from_taskbar(hwnd: isize) -> std::io::Result<()> {
    set_x11_state(
        hwnd,
        true,
        b"_NET_WM_STATE_SKIP_TASKBAR",
        Some(b"_NET_WM_STATE_SKIP_PAGER"),
    )
}

pub(crate) fn set_window_opacity(hwnd: isize, opacity: u8) -> std::io::Result<()> {
    use std::io::Error;
    use x11rb::{
        protocol::xproto::{AtomEnum, ConnectionExt, PropMode},
        wrapper::ConnectionExt as _,
    };
    if hwnd <= 0 {
        return Err(Error::from(std::io::ErrorKind::Unsupported));
    }
    let window = u32::try_from(hwnd).map_err(|_| Error::from(std::io::ErrorKind::Unsupported))?;
    let (conn, _) = x11rb::connect(None).map_err(Error::other)?;
    let atom = conn
        .intern_atom(false, b"_NET_WM_WINDOW_OPACITY")
        .map_err(Error::other)?
        .reply()
        .map_err(Error::other)?
        .atom;
    let cookie = if opacity >= 100 {
        conn.delete_property(window, atom)
    } else {
        let cardinal = ((u64::from(opacity) * u64::from(u32::MAX)) / 100) as u32;
        conn.change_property32(PropMode::REPLACE, window, atom, AtomEnum::CARDINAL, &[cardinal])
    };
    cookie
        .map_err(Error::other)?
        .check()
        .map_err(Error::other)
}

fn set_x11_state(
    hwnd: isize,
    on: bool,
    state: &[u8],
    second: Option<&[u8]>,
) -> std::io::Result<()> {
    use std::io::Error;
    use x11rb::{
        connection::Connection,
        protocol::xproto::{ClientMessageEvent, ConnectionExt, EventMask},
    };
    let window = u32::try_from(hwnd).map_err(|_| Error::from(std::io::ErrorKind::Unsupported))?;
    let (conn, screen) = x11rb::connect(None).map_err(Error::other)?;
    let atom = |name: &[u8]| -> std::io::Result<u32> {
        Ok(conn
            .intern_atom(false, name)
            .map_err(Error::other)?
            .reply()
            .map_err(Error::other)?
            .atom)
    };
    let event = ClientMessageEvent::new(
        32,
        window,
        atom(b"_NET_WM_STATE")?,
        [
            u32::from(on),
            atom(state)?,
            second.map(atom).transpose()?.unwrap_or(0),
            1,
            0,
        ],
    );
    conn.send_event(
        false,
        conn.setup().roots[screen].root,
        EventMask::SUBSTRUCTURE_REDIRECT | EventMask::SUBSTRUCTURE_NOTIFY,
        event,
    )
    .map_err(Error::other)?
    .check()
    .map_err(Error::other)
}
pub(crate) fn cloaked(_hwnd: isize) -> bool {
    false
}
pub(crate) fn covered(_hwnd: isize) -> bool {
    false
}
pub(crate) fn refresh_obstruction(_hwnd: isize) {}
pub(crate) fn clear_temporary() {}
pub(crate) fn temporarily_raised() -> bool {
    false
}
