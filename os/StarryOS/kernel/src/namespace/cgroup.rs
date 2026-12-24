use alloc::sync::Arc;

use ax_cgroup::CgroupNode;

pub struct CgroupNamespace {
    pub(crate) owner: super::user::Namespace,
    inner: ax_cgroup::CgroupNamespace,
}

impl core::ops::Deref for CgroupNamespace {
    type Target = ax_cgroup::CgroupNamespace;
    fn deref(&self) -> &Self::Target {
        &self.inner
    }
}

use crate::sync::RawSpinLock;

/// The initial cgroup namespace rooted at the global cgroup hierarchy.
pub static ROOT_CGROUP_NS: ax_lazyinit::LazyLock<Arc<RawSpinLock<CgroupNamespace>>> =
    ax_lazyinit::LazyLock::new(|| {
        new_cgroup_namespace(ax_cgroup::root(), super::ROOT_USER_NS.clone())
    });

/// Create a new cgroup namespace rooted at the supplied membership.
pub fn new_cgroup_namespace(
    root: Arc<CgroupNode>,
    owner: super::user::Namespace,
) -> Arc<RawSpinLock<CgroupNamespace>> {
    Arc::new(RawSpinLock::new(CgroupNamespace {
        owner,
        inner: ax_cgroup::CgroupNamespace::new(root),
    }))
}
