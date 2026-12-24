use alloc::sync::Arc;
use core::sync::atomic::AtomicU64;

use crate::sync::RawSpinLock;

static NEXT_IPC_NS_ID: AtomicU64 = AtomicU64::new(0);

/// The initial root IPC namespace, shared by all processes until
/// they call `unshare(CLONE_NEWIPC)` or `clone(CLONE_NEWIPC)`.
pub static ROOT_IPC_NS: ax_lazyinit::LazyLock<Arc<RawSpinLock<IpcNamespace>>> =
    ax_lazyinit::LazyLock::new(|| Arc::new(RawSpinLock::new(IpcNamespace::new_root())));

/// Per-process IPC namespace.
///
/// Isolates System V IPC objects (shared memory, semaphores, message
/// queues) and POSIX message queues so that processes in different
/// IPC namespaces cannot access each other's IPC resources.
pub struct IpcNamespace {
    pub ns_id: u64,
    pub(crate) semaphores: Arc<crate::sync::Mutex<crate::ipc::sem::Registry>>,
    pub(crate) mqueue: Arc<crate::ipc::mqueue::MqNamespace>,
}

impl IpcNamespace {
    pub fn new_root() -> Self {
        Self {
            semaphores: Arc::new(crate::sync::Mutex::new(Default::default())),
            mqueue: Arc::new(crate::ipc::mqueue::MqNamespace::new()),
            ns_id: NEXT_IPC_NS_ID.fetch_add(1, core::sync::atomic::Ordering::Relaxed),
        }
    }
}
