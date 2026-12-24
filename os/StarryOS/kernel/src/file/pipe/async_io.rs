//! Signal-driven pipe I/O. A registration belongs to an open file
//! description. Duplicate descriptors share it, reopened FIFOs do not.
use alloc::{
    sync::{Arc, Weak},
    vec::Vec,
};
use core::sync::atomic::{AtomicBool, Ordering};

use starry_signal::{SignalInfo, Signo};

use super::{Pipe, PipeAccess};
use crate::{
    StarryError, StarryResult,
    sync::Mutex,
    task::{
        Cred, PidIdentity, current_pid_view, current_user_task, send_signal_to_process_data,
        send_signal_to_task,
    },
};

const THREAD: i32 = 0;
const PROCESS: i32 = 1;
const GROUP: i32 = 2;

#[derive(Clone)]
struct Owner {
    kind: i32,
    identity: Weak<PidIdentity>,
    sender: Arc<Cred>,
}

impl Owner {
    fn resolve(kind: i32, pid: i32) -> StarryResult<Option<Self>> {
        if !matches!(kind, THREAD | PROCESS | GROUP) || pid < 0 {
            return Err(StarryError::InvalidInput);
        }
        if pid == 0 {
            return Ok(None);
        }
        let view = current_pid_view();
        let id = match kind {
            THREAD => view.resolve_thread((pid as u32).try_into()?)?,
            PROCESS => view.resolve_process((pid as u32).try_into()?)?,
            GROUP => view.resolve_group((pid as u32).try_into()?)?.identity(),
            _ => unreachable!(),
        };
        Ok(Some(Self {
            kind,
            identity: Arc::downgrade(&id),
            sender: current_user_task().as_thread().cred(),
        }))
    }

    fn deliver(&self, signal: SignalInfo) {
        let Some(id) = self.identity.upgrade() else {
            return;
        };
        if self.kind == GROUP {
            if let Some(group) = id.process_group() {
                for member in group.processes() {
                    self.signal_one(&member.identity(), signal);
                }
            }
        } else {
            self.signal_one(&id, signal);
        }
    }

    fn signal_one(&self, id: &PidIdentity, signal: SignalInfo) {
        let Some(task) = id.live_task() else { return };
        let target = task.as_thread().cred();
        // Check the credential saved by F_SETOWN, never the writer's.
        if !self.sender.has_cap_kill()
            && ![self.sender.uid, self.sender.euid]
                .iter()
                .any(|uid| *uid == target.uid || *uid == target.suid)
        {
            return;
        }
        if self.kind == THREAD {
            let _ = send_signal_to_task(&task, None, Some(signal));
        } else if let Some(process) = id.live_data() {
            let _ = send_signal_to_process_data(&process, Some(signal));
        }
    }
}

#[derive(Default)]
struct State {
    fd: Option<i32>,
    signal: Option<Signo>,
    owner: Option<Owner>,
}

#[derive(Default)]
pub(super) struct Registration(Mutex<Option<Arc<Mutex<State>>>>);

type Listener = (PipeAccess, Weak<Mutex<State>>);

#[derive(Default)]
pub(super) struct Listeners {
    registered: AtomicBool,
    endpoints: Mutex<Vec<Listener>>,
}

impl Listeners {
    pub(super) fn notify(&self, readable: bool) {
        if !self.registered.load(Ordering::Acquire) {
            return;
        }
        let targets = {
            let mut list = self.endpoints.lock();
            list.retain(|(_, state)| state.strong_count() != 0);
            self.registered.store(!list.is_empty(), Ordering::Release);
            list.iter()
                .filter(|(access, _)| {
                    if readable {
                        access.reads()
                    } else {
                        access.writes()
                    }
                })
                .filter_map(|(_, state)| state.upgrade())
                .collect::<Vec<_>>()
        };
        // Signal handlers may close or reconfigure the pipe.
        for target in targets {
            let (owner, signal) = {
                let state = target.lock();
                let (Some(fd), Some(owner)) = (state.fd, state.owner.clone()) else {
                    continue;
                };
                let signal = match state.signal {
                    Some(signo) => SignalInfo::new_poll(signo, fd, readable),
                    None => SignalInfo::new_kernel(Signo::SIGIO),
                };
                (owner, signal)
            };
            owner.deliver(signal);
        }
    }
}

impl Pipe {
    fn registration(&self) -> Arc<Mutex<State>> {
        self.registration
            .0
            .lock()
            .get_or_insert_with(|| {
                let state = Arc::new(Mutex::new(State::default()));
                let listeners = &self.shared.listeners;
                let mut list = listeners.endpoints.lock();
                list.retain(|(_, state)| state.strong_count() != 0);
                list.push((self.access, Arc::downgrade(&state)));
                listeners.registered.store(true, Ordering::Release);
                state
            })
            .clone()
    }

    pub(crate) fn configure_async(&self, fd: Option<i32>) {
        self.registration().lock().fd = fd;
    }

    pub(super) fn async_enabled(&self) -> bool {
        self.registration
            .0
            .lock()
            .as_ref()
            .is_some_and(|s| s.lock().fd.is_some())
    }

    pub(crate) fn set_async_owner(&self, kind: i32, pid: i32) -> StarryResult<()> {
        let owner = Owner::resolve(kind, pid)?;
        self.registration().lock().owner = owner;
        Ok(())
    }

    pub(crate) fn async_owner(&self) -> [i32; 2] {
        let owner = self.registration().lock().owner.clone();
        let Some(owner) = owner else {
            return [PROCESS, 0];
        };
        let number = owner
            .identity
            .upgrade()
            .and_then(|id| current_pid_view().visible_number(&id));
        [owner.kind, number.map_or(0, |n| n.get() as i32)]
    }

    pub(crate) fn set_async_signal(&self, value: usize) -> StarryResult<()> {
        let signal = if value == 0 {
            None
        } else {
            Some(
                u8::try_from(value)
                    .ok()
                    .and_then(Signo::from_repr)
                    .ok_or(StarryError::InvalidInput)?,
            )
        };
        self.registration().lock().signal = signal;
        Ok(())
    }

    pub(crate) fn async_signal(&self) -> isize {
        self.registration().lock().signal.map_or(0, |s| s as isize)
    }
}
