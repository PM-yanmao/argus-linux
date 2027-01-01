//! Plasma enumerates both native and XWayland windows. Fall back to EWMH elsewhere.
use super::plasma;
use crate::{
    ProcessBirthMs,
    actions::ActionError,
    app_windows::{ProcessWindow, TaskbarWindow, WindowAction, WindowScan, WindowState},
};
use x11rb::{
    connection::Connection,
    protocol::xproto::{AtomEnum, ClientMessageEvent, ConnectionExt, EventMask},
    rust_connection::RustConnection,
};

x11rb::atom_manager! {
    Atoms: AtomsCookie {
        _NET_CLIENT_LIST_STACKING, _NET_WM_PID, _NET_WM_NAME, _NET_WM_STATE,
        _NET_WM_STATE_SKIP_TASKBAR, _NET_WM_STATE_HIDDEN, _NET_WM_STATE_MAXIMIZED_VERT,
        _NET_WM_STATE_MAXIMIZED_HORZ, _NET_CLOSE_WINDOW, _NET_ACTIVE_WINDOW, WM_CHANGE_STATE,
    }
}
struct Desktop {
    c: RustConnection,
    root: u32,
    a: Atoms,
}
impl Desktop {
    fn open() -> Option<Self> {
        std::env::var_os("DISPLAY")?;
        let (c, n) = x11rb::connect(None).ok()?;
        let root = c.setup().roots[n].root;
        let a = Atoms::new(&c).ok()?.reply().ok()?;
        Some(Self { c, root, a })
    }
    fn values(&self, w: u32, prop: u32) -> Option<Vec<u32>> {
        let reply = self
            .c
            .get_property(false, w, prop, AtomEnum::ANY, 0, 16384)
            .ok()?
            .reply()
            .ok()?;
        Some(reply.value32()?.collect())
    }
    fn scan(&self) -> WindowScan {
        let mut result = WindowScan::default();
        let clients = self
            .values(self.root, self.a._NET_CLIENT_LIST_STACKING)
            .unwrap_or_default();
        let pending: Vec<_> = clients
            .into_iter()
            .rev()
            .filter_map(|w| {
                Some((
                    w,
                    self.c
                        .get_property(false, w, self.a._NET_WM_PID, AtomEnum::CARDINAL, 0, 1)
                        .ok()?,
                    self.c
                        .get_property(false, w, self.a._NET_WM_STATE, AtomEnum::ATOM, 0, 128)
                        .ok()?,
                    self.c
                        .get_property(false, w, self.a._NET_WM_NAME, AtomEnum::ANY, 0, 1024)
                        .ok()?,
                ))
            })
            .collect();
        for (w, pid, states, title) in pending {
            let Some(pid) = pid
                .reply()
                .ok()
                .and_then(|r| r.value32()?.next())
                .filter(|p| *p > 0)
            else {
                continue;
            };
            let Ok(reply) = states.reply() else { continue };
            let flags: Vec<_> = reply.value32().into_iter().flatten().collect();
            if !flags.contains(&self.a._NET_WM_STATE_HIDDEN) {
                result.visible_pids.insert(pid);
            }
            if flags.contains(&self.a._NET_WM_STATE_SKIP_TASKBAR) {
                continue;
            }
            let title = title
                .reply()
                .map(|r| String::from_utf8_lossy(&r.value).into_owned())
                .unwrap_or_default();
            result.taskbar.push(TaskbarWindow {
                pid,
                handle: w as isize,
                title: title.into(),
                hung_since: None,
            });
        }
        result
    }
    fn state(&self, w: u32) -> Option<WindowState> {
        let flags = self.values(w, self.a._NET_WM_STATE)?;
        Some(if flags.contains(&self.a._NET_WM_STATE_HIDDEN) {
            WindowState::Minimized
        } else if flags.contains(&self.a._NET_WM_STATE_MAXIMIZED_VERT)
            && flags.contains(&self.a._NET_WM_STATE_MAXIMIZED_HORZ)
        {
            WindowState::Maximized
        } else {
            WindowState::Normal
        })
    }
    fn send(&self, w: u32, atom: u32, data: [u32; 5]) -> Result<(), ActionError> {
        self.c
            .send_event(
                false,
                self.root,
                EventMask::SUBSTRUCTURE_REDIRECT | EventMask::SUBSTRUCTURE_NOTIFY,
                ClientMessageEvent::new(32, w, atom, data),
            )
            .map_err(|_| ActionError::Refused)?
            .check()
            .map_err(|_| ActionError::Refused)
    }
}
pub fn picked_birth(pid: u32) -> Option<ProcessBirthMs> {
    let text = std::fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
    let stat = super::process::parse_proc_pid_stat(&text)?;
    let birth = super::process::birth_ms_from_ticks(
        super::system::read_boot_time_secs(),
        stat.starttime_ticks,
        super::process::clk_tck(),
    );
    (pid == stat.pid && birth.0 > 0).then_some(birth)
}

pub fn scan() -> WindowScan {
    if let Some(d) = plasma::Desktop::open() {
        return d.scan();
    }
    Desktop::open().map(|d| d.scan()).unwrap_or_default()
}
pub fn plasma_top(on: bool) -> std::io::Result<()> {
    plasma::Desktop::open()
        .ok_or(std::io::ErrorKind::Unsupported)?
        .top(on)
}
pub fn window(pid: u32) -> Option<ProcessWindow> {
    if let Some(d) = plasma::Desktop::open() {
        return d.window(pid);
    }
    let d = Desktop::open()?;
    let handle = d.scan().taskbar.into_iter().find(|w| w.pid == pid)?.handle;
    Some(ProcessWindow {
        handle,
        state: d.state(handle as u32).unwrap_or(WindowState::Normal),
    })
}
pub fn state(handle: isize) -> Option<WindowState> {
    if handle as u64 > u32::MAX as u64 {
        return plasma::Desktop::open()?.state(handle);
    }
    Desktop::open()?.state(handle.try_into().ok()?)
}
pub fn control(
    pid: u32,
    time: ProcessBirthMs,
    handle: Option<isize>,
    action: WindowAction,
) -> Result<(), ActionError> {
    if handle.is_none_or(|h| h as u64 > u32::MAX as u64)
        && let Some(d) = plasma::Desktop::open()
    {
        return d.control(pid, time, handle, action);
    }
    let d = Desktop::open().ok_or(ActionError::Refused)?;
    let w = d
        .scan()
        .taskbar
        .into_iter()
        .find(|w| w.pid == pid && handle.is_none_or(|h| h == w.handle))
        .ok_or(ActionError::NotFound)?
        .handle as u32;
    super::actions::verify(pid, time)?;
    if d.values(w, d.a._NET_WM_PID).as_deref() != Some(&[pid]) {
        return Err(ActionError::NotFound);
    }
    let activate = || d.send(w, d.a._NET_ACTIVE_WINDOW, [2, 0, 0, 0, 0]);
    match action {
        WindowAction::Close => d.send(w, d.a._NET_CLOSE_WINDOW, [0, 2, 0, 0, 0]),
        WindowAction::BringToFront => activate(),
        WindowAction::Minimize => d.send(w, d.a.WM_CHANGE_STATE, [3, 0, 0, 0, 0]),
        WindowAction::Maximize | WindowAction::Restore => {
            activate()?;
            d.send(
                w,
                d.a._NET_WM_STATE,
                [
                    u32::from(action == WindowAction::Maximize),
                    d.a._NET_WM_STATE_MAXIMIZED_VERT,
                    d.a._NET_WM_STATE_MAXIMIZED_HORZ,
                    2,
                    0,
                ],
            )
        }
    }
}
