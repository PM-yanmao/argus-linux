use super::{Accelerator, HostEvent, RegisterError, Registrar, System};
use std::{
    sync::{LazyLock, Mutex, mpsc},
    thread,
    time::Duration,
};
use x11rb::{
    connection::Connection,
    protocol::{
        Event,
        xproto::{ConnectionExt, GrabMode, ModMask},
    },
};

struct Grab(i32, mpsc::Sender<()>, thread::JoinHandle<()>);
static GRABS: LazyLock<Mutex<Vec<Grab>>> = LazyLock::new(Default::default);

fn keysym(vk: u16) -> Option<u32> {
    Some(match vk {
        0x41..=0x5a => u32::from(vk) + 32,
        0x30..=0x39 | 32 => u32::from(vk),
        0x70..=0x87 => u32::from(vk) - 0x70 + 0xffbe,
        8 => 0xff08,
        9 => 0xff09,
        13 => 0xff0d,
        27 => 0xff1b,
        33 => 0xff55,
        34 => 0xff56,
        35 => 0xff57,
        36 => 0xff50,
        37..=40 => 0xff51 + u32::from(vk) - 37,
        45 => 0xff63,
        46 => 0xffff,
        _ => return None,
    })
}

impl Registrar for System<'_> {
    fn register(&mut self, a: &Accelerator) -> Result<(), RegisterError> {
        if self.0.hwnd().unwrap_or(-1) <= 0 {
            return Err(RegisterError::Os(95));
        }
        let sym = keysym(a.virtual_key()).ok_or(RegisterError::Os(95))?;
        let (conn, screen) = x11rb::connect(None).map_err(|_| RegisterError::Os(5))?;
        let setup = conn.setup();
        let root = setup.roots[screen].root;
        let first = setup.min_keycode;
        let mapping = conn
            .get_keyboard_mapping(first, setup.max_keycode - first + 1)
            .map_err(|_| RegisterError::Os(5))?
            .reply()
            .map_err(|_| RegisterError::Os(5))?;
        let key = first
            + mapping
                .keysyms
                .chunks(usize::from(mapping.keysyms_per_keycode).max(1))
                .position(|row| row.first() == Some(&sym))
                .ok_or(RegisterError::Os(95))? as u8;
        let mut mask = ModMask::default();
        for (bit, flag) in [
            (1, ModMask::M1),
            (2, ModMask::CONTROL),
            (4, ModMask::SHIFT),
            (8, ModMask::M4),
        ] {
            if a.modifiers() & bit != 0 {
                mask |= flag;
            }
        }
        for extra in [
            ModMask::default(),
            ModMask::LOCK,
            ModMask::M2,
            ModMask::LOCK | ModMask::M2,
        ] {
            conn.grab_key(
                false,
                root,
                mask | extra,
                key,
                GrabMode::ASYNC,
                GrabMode::ASYNC,
            )
            .map_err(|_| RegisterError::Os(5))?
            .check()
            .map_err(|_| RegisterError::Taken)?;
        }
        let host = self.0.clone();
        let (tx, rx) = mpsc::channel();
        let worker = thread::Builder::new()
            .name("argus-hotkey".into())
            .spawn(move || {
                let mut last = 0u32;
                while let Err(mpsc::RecvTimeoutError::Timeout) =
                    rx.recv_timeout(Duration::from_millis(60))
                {
                    loop {
                        match conn.poll_for_event() {
                            Ok(Some(Event::KeyPress(e))) if e.detail == key => {
                                if last == 0 || e.time.wrapping_sub(last) > 350 {
                                    host.emit(HostEvent::Restored(
                                        crate::native_runtime::RestoredInfo {
                                            from: "hotkey".into(),
                                            ..Default::default()
                                        },
                                    ));
                                }
                                last = e.time;
                            }
                            Ok(Some(_)) => {}
                            Ok(None) => break,
                            Err(_) => return,
                        }
                    }
                }
            })
            .map_err(|_| RegisterError::Os(11))?;
        GRABS.lock().unwrap().push(Grab(a.id(), tx, worker));
        Ok(())
    }
    fn unregister(&mut self, a: &Accelerator) {
        let mut grabs = GRABS.lock().unwrap();
        if let Some(i) = grabs.iter().position(|g| g.0 == a.id()) {
            let Grab(_, tx, worker) = grabs.swap_remove(i);
            drop(tx);
            let _ = worker.join();
        }
    }
}
