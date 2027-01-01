//! KDE Plasma's compositor-provided native and XWayland task list.
use crate::{
    ProcessBirthMs,
    actions::ActionError,
    app_windows::{ProcessWindow, TaskbarWindow, WindowAction, WindowScan, WindowState},
};
use std::hash::{Hash, Hasher};
use wayland_client::{
    Connection, Dispatch, EventQueue, QueueHandle,
    globals::{GlobalListContents, registry_queue_init},
    protocol::wl_registry,
};
use wayland_protocols_plasma::plasma_window_management::client::{
    org_kde_plasma_window as win, org_kde_plasma_window_management as wm,
};
type Manager = wm::OrgKdePlasmaWindowManagement;
type Window = win::OrgKdePlasmaWindow;
const ACTIVE: u32 = 1;
const MIN: u32 = 2;
const MAX: u32 = 4;
const ABOVE: u32 = 16;
const SKIP: u32 = 0x1000;

struct Entry {
    window: Window,
    pid: u32,
    flags: u32,
    title: String,
    handle: isize,
    ready: bool,
}
impl Entry {
    fn state(&self) -> WindowState {
        if self.flags & MIN != 0 {
            WindowState::Minimized
        } else if self.flags & MAX != 0 {
            WindowState::Maximized
        } else {
            WindowState::Normal
        }
    }
    fn listed(&self) -> bool {
        self.ready && self.pid > 0 && self.flags & SKIP == 0
    }
}
#[derive(Default)]
struct List(Vec<Entry>);

impl Dispatch<wl_registry::WlRegistry, GlobalListContents> for List {
    fn event(
        _: &mut Self,
        _: &wl_registry::WlRegistry,
        _: wl_registry::Event,
        _: &GlobalListContents,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}
// Keep the token exactly representable in UI JSON, outside X11's XID range.
fn token(uuid: &str) -> isize {
    let mut h = std::collections::hash_map::DefaultHasher::new();
    uuid.hash(&mut h);
    ((h.finish() & ((1u64 << 51) - 1)) | (1u64 << 51)) as isize
}
impl Dispatch<Manager, ()> for List {
    fn event(
        list: &mut Self,
        manager: &Manager,
        event: wm::Event,
        _: &(),
        _: &Connection,
        q: &QueueHandle<Self>,
    ) {
        if let wm::Event::WindowWithUuid { uuid, .. } = event {
            let handle = token(&uuid);
            let window = manager.get_window_by_uuid(uuid, q, ());
            list.0.push(Entry {
                window,
                handle,
                pid: 0,
                flags: 0,
                title: String::new(),
                ready: false,
            });
        }
    }
}
impl Dispatch<Window, ()> for List {
    fn event(
        list: &mut Self,
        w: &Window,
        event: win::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        let Some(e) = list.0.iter_mut().find(|e| e.window == *w) else {
            return;
        };
        match event {
            win::Event::TitleChanged { title } => e.title = title,
            win::Event::StateChanged { flags } => e.flags = flags,
            win::Event::PidChanged { pid } => e.pid = pid,
            win::Event::InitialState => e.ready = true,
            win::Event::Unmapped => list.0.retain(|e| e.window != *w),
            _ => {}
        }
    }
}

pub(super) struct Desktop {
    q: EventQueue<List>,
    list: List,
    _manager: Manager,
}
impl Desktop {
    pub(super) fn open() -> Option<Self> {
        std::env::var_os("WAYLAND_DISPLAY")?;
        if !cfg!(target_pointer_width = "64") {
            return None;
        }
        let c = Connection::connect_to_env().ok()?;
        let (globals, mut q) = registry_queue_init::<List>(&c).ok()?;
        let manager: Manager = globals.bind(&q.handle(), 13..=18, ()).ok()?;
        let mut list = List::default();
        q.roundtrip(&mut list).ok()?;
        q.roundtrip(&mut list).ok()?;
        Some(Self {
            q,
            list,
            _manager: manager,
        })
    }
    pub(super) fn scan(&self) -> WindowScan {
        let mut out = WindowScan::default();
        for e in self.list.0.iter().filter(|e| e.listed()) {
            if e.flags & MIN == 0 {
                out.visible_pids.insert(e.pid);
            }
            out.taskbar.push(TaskbarWindow {
                pid: e.pid,
                handle: e.handle,
                title: e.title.as_str().into(),
                hung_since: None,
            });
        }
        out
    }
    fn find(&self, pid: u32, h: Option<isize>) -> Option<&Entry> {
        let mut matches = self
            .list
            .0
            .iter()
            .filter(|e| e.listed() && e.pid == pid && h.is_none_or(|id| e.handle == id));
        let first = matches.next()?;
        if h.is_some() && matches.next().is_some() {
            return None;
        }
        Some(first)
    }
    pub(super) fn window(&self, pid: u32) -> Option<ProcessWindow> {
        let e = self.find(pid, None)?;
        Some(ProcessWindow {
            handle: e.handle,
            state: e.state(),
        })
    }
    pub(super) fn state(&self, h: isize) -> Option<WindowState> {
        self.list
            .0
            .iter()
            .find(|e| e.handle == h && e.listed())
            .map(Entry::state)
    }
    pub(super) fn control(
        mut self,
        pid: u32,
        time: ProcessBirthMs,
        h: Option<isize>,
        action: WindowAction,
    ) -> Result<(), ActionError> {
        let entry = self.find(pid, h).ok_or(ActionError::NotFound)?;
        super::actions::verify(pid, time)?;
        let capability = match action {
            WindowAction::Close => 0x100,
            WindowAction::Minimize => 0x200,
            WindowAction::Maximize => 0x400,
            _ => 0,
        };
        if capability != 0 && entry.flags & capability == 0 {
            return Err(ActionError::WindowRejected);
        }
        let w = &entry.window;
        match action {
            WindowAction::Close => w.close(),
            WindowAction::BringToFront => w.set_state(ACTIVE | MIN, ACTIVE),
            WindowAction::Minimize => w.set_state(MIN, MIN),
            WindowAction::Maximize => w.set_state(MAX | MIN, MAX),
            WindowAction::Restore => w.set_state(MAX | MIN, 0),
        }
        self.q
            .roundtrip(&mut self.list)
            .map_err(|_| ActionError::WindowRejected)?;
        Ok(())
    }
    pub(super) fn top(mut self, on: bool) -> std::io::Result<()> {
        let mut own = self
            .list
            .0
            .iter()
            .filter(|e| e.listed() && e.pid == std::process::id());
        let first = own.next().ok_or(std::io::ErrorKind::NotFound)?;
        let e = if let Some(other) = own.next() {
            [first, other]
                .into_iter()
                .chain(own)
                .find(|e| e.flags & ACTIVE != 0)
                .ok_or(std::io::ErrorKind::NotFound)?
        } else {
            first
        };
        e.window.set_state(ABOVE, if on { ABOVE } else { 0 });
        self.q
            .roundtrip(&mut self.list)
            .map_err(std::io::Error::other)?;
        Ok(())
    }
}

#[test]
#[ignore = "requires an isolated KDE Wayland test desktop and kwrite"]
fn isolated_plasma_actions() {
    assert_eq!(
        std::env::var("WAYLAND_DISPLAY").unwrap(),
        "argus-test-display"
    );
    let mut child = std::process::Command::new("kwrite")
        .env("QT_QPA_PLATFORM", "wayland")
        .spawn()
        .unwrap();
    let pid = child.id();
    let poll = |check: &dyn Fn() -> bool| {
        for _ in 0..60 {
            if check() {
                return true;
            }
            std::thread::sleep(std::time::Duration::from_millis(100));
        }
        false
    };
    assert!(poll(&|| Desktop::open()
        .and_then(|d| d.window(pid))
        .is_some()));
    let stat = super::process::parse_proc_pid_stat(
        &std::fs::read_to_string(format!("/proc/{pid}/stat")).unwrap(),
    )
    .unwrap();
    let birth = super::process::birth_ms_from_ticks(
        super::system::read_boot_time_secs(),
        stat.starttime_ticks,
        super::process::clk_tck(),
    );
    let h = super::windows::window(pid).unwrap().handle;
    let act = |a| super::windows::control(pid, birth, Some(h), a).unwrap();
    assert!(super::windows::control(pid, ProcessBirthMs(1), Some(h), WindowAction::Close).is_err());
    for (action, expected) in [
        (WindowAction::Maximize, WindowState::Maximized),
        (WindowAction::Restore, WindowState::Normal),
        (WindowAction::Minimize, WindowState::Minimized),
        (WindowAction::BringToFront, WindowState::Normal),
    ] {
        act(action);
        assert!(
            poll(&|| super::windows::state(h) == Some(expected)),
            "{action:?}"
        );
    }
    act(WindowAction::Close);
    assert!(poll(&|| super::windows::state(h).is_none()));
    if !poll(&|| !std::path::Path::new(&format!("/proc/{pid}/exe")).exists()) {
        let _ = child.kill();
    }
    let _ = child.wait();
}

#[test]
fn token_is_stable_and_json_safe() {
    let v = token("test");
    assert_eq!(v, token("test"));
    assert_ne!(v, token("other"));
    assert!(v as u64 > u32::MAX as u64 && (v as u64) < (1 << 53));
}
