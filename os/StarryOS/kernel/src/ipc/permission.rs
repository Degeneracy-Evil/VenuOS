//! Linux IPC permission records shared by in-kernel IPC objects.

use bytemuck::AnyBitPattern;
use linux_raw_sys::{
    ctypes::{c_long, c_ushort},
    general::*,
};

/// Data structure used to pass permission information to IPC operations.
#[repr(C)]
#[derive(Clone, Copy, AnyBitPattern, bytemuck::NoUninit)]
pub struct IpcPerm {
    /// Key supplied to msgget(2)
    pub key: __kernel_key_t,
    /// Effective UID of owner
    pub uid: __kernel_uid_t,
    /// Effective GID of owner
    pub gid: __kernel_gid_t,
    /// Effective UID of creator
    pub cuid: __kernel_uid_t,
    /// Effective GID of creator
    pub cgid: __kernel_gid_t,
    /// Permissions (least significant 9 bits define access permissions)
    pub mode: __kernel_mode_t,
    /// Sequence number
    pub seq: c_ushort,
    /// Padding
    pub pad: c_ushort,
    /// Explicitly initialized ABI alignment bytes before the 64-bit fields.
    pub alignment_pad: u32,
    /// Unused field
    pub unused0: c_long,
    /// Unused field
    pub unused1: c_long,
}

impl IpcPerm {
    pub(crate) fn check(&self, cred: &crate::task::Cred, requested: u32) -> crate::StarryResult {
        let shift = if cred.euid == self.uid || cred.euid == self.cuid {
            6
        } else if cred.in_group(self.gid) || cred.in_group(self.cgid) {
            3
        } else {
            0
        };
        let need = (requested | (requested >> 3) | (requested >> 6)) & 7;
        if (self.mode >> shift) & need == need || cred.has_cap(CAP_IPC_OWNER) {
            Ok(())
        } else {
            Err(crate::StarryError::PermissionDenied)
        }
    }

    pub(crate) fn owner(&self, cred: &crate::task::Cred) -> crate::StarryResult {
        if cred.euid == self.uid || cred.euid == self.cuid || cred.has_cap_sys_admin() {
            Ok(())
        } else {
            Err(crate::StarryError::OperationNotPermitted)
        }
    }

    /// Applies the fields that Linux permits userspace to change via IPC_SET.
    pub(crate) fn update_from_user(&mut self, requested: &Self) {
        const PERMISSION_BITS: __kernel_mode_t = 0o777;

        self.uid = requested.uid;
        self.gid = requested.gid;
        self.mode = (self.mode & !PERMISSION_BITS) | (requested.mode & PERMISSION_BITS);
    }
}
