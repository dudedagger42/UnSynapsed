use super::{Ticks, load};
use std::{ffi::c_int, mem::MaybeUninit};

use mach2::{mach_init::mach_host_self, mach_port::mach_port_deallocate, traps::mach_task_self};
struct Host(libc::mach_port_t);
impl Drop for Host {
    fn drop(&mut self) {
        // SAFETY: balance one send right obtained by mach_host_self.
        unsafe {
            mach_port_deallocate(mach_task_self(), self.0);
        }
    }
}

pub(super) fn ticks() -> Option<Ticks> {
    let mut record = MaybeUninit::<libc::host_cpu_load_info>::zeroed();
    let mut n = libc::HOST_CPU_LOAD_INFO_COUNT;
    // SAFETY: the selected flavor fills host_cpu_load_info in units
    // of natural_t. Never consume a short or failed return.
    let values = unsafe {
        let port = Host(mach_host_self());
        if libc::host_statistics(
            port.0,
            libc::HOST_CPU_LOAD_INFO,
            record.as_mut_ptr().cast(),
            &mut n,
        ) != 0
            || n != libc::HOST_CPU_LOAD_INFO_COUNT
        {
            return None;
        }
        record.assume_init().cpu_ticks
    };
    Some(Ticks {
        all: values.map(u64::from).into_iter().sum(),
        idle: u64::from(values[libc::CPU_STATE_IDLE as usize]),
    })
}
pub(super) fn memory() -> Option<u8> {
    let mut data = MaybeUninit::<libc::vm_statistics64>::zeroed();
    let mut n = libc::HOST_VM_INFO64_COUNT;
    // SAFETY: buffer layout and count match the VM_INFO64 flavor.
    let pages = unsafe {
        let port = Host(mach_host_self());
        if libc::host_statistics64(
            port.0,
            libc::HOST_VM_INFO64 as c_int,
            data.as_mut_ptr().cast(),
            &mut n,
        ) != 0
            || n != libc::HOST_VM_INFO64_COUNT
        {
            return None;
        }
        data.assume_init()
    };
    let used = [
        pages.active_count,
        pages.wire_count,
        pages.compressor_page_count,
    ]
    .map(u64::from)
    .into_iter()
    .sum::<u64>();
    let available = u64::from(pages.free_count) + u64::from(pages.inactive_count);
    load(used, used + available)
}
pub(super) struct Gpu;
impl Gpu {
    pub fn open() -> Option<Self> {
        crate::mac::vitals::gpu().map(|_| Self)
    }
    pub fn utilization(&mut self) -> Option<u8> {
        crate::mac::vitals::gpu()
    }
}
