use alloc::sync::Arc;
use core::sync::atomic::AtomicU64;

use crate::sync::RawSpinLock;

static NEXT_NET_NS_ID: AtomicU64 = AtomicU64::new(0);

/// The initial root network namespace, shared by all processes until
/// they call `unshare(CLONE_NEWNET)` or `clone(CLONE_NEWNET)`.
pub static ROOT_NET_NS: ax_lazyinit::LazyLock<Arc<RawSpinLock<NetNamespace>>> =
    ax_lazyinit::LazyLock::new(|| Arc::new(RawSpinLock::new(NetNamespace::new_root())));

/// Identity and IPv4 configuration for one network namespace.
pub struct NetNamespace {
    pub(crate) owner: super::user::Namespace,
    pub ns_id: u64,
    pub(crate) all_tag: i32,
    pub(crate) default_tag: i32,
    pub(crate) loopback_tag: i32,
    pub(crate) loopback_up: bool,
    pub(crate) loopback_mtu: Option<usize>,
}

impl NetNamespace {
    pub fn new_root() -> Self {
        Self {
            owner: super::ROOT_USER_NS.clone(),
            all_tag: 0,
            default_tag: 0,
            loopback_tag: 0,
            loopback_up: true,
            loopback_mtu: None,
            ns_id: NEXT_NET_NS_ID.fetch_add(1, core::sync::atomic::Ordering::Relaxed),
        }
    }

    pub fn clone_ns(&self) -> Self {
        // Each new netns creates its own loopback device with fresh defaults.
        Self {
            loopback_up: false,
            ..Self::new_root()
        }
    }
}
