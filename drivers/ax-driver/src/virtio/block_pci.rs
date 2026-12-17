//! VirtIO block transport over PCI.
//!
//! The block runtime itself lives in the sibling `block` module; this module
//! only adds what the PCI transport needs: endpoint probing, INTx binding
//! resolution, and a hard IRQ endpoint for the VirtIO PCI ISR status byte.

extern crate alloc;

use alloc::{boxed::Box, format};

use dma_api::DmaCoherency;
use mmio_api::MmioRaw;
use pcie::{Endpoint, PciCapability};
use rdif_block::{ControlEvent, HardIrqHandler, IrqAck, IrqQueueMask};
use rdrive::probe::{OnProbeError, pci::ProbePci};
use virtio_drivers::transport::{DeviceType, pci::VIRTIO_PCI_CAP_ISR_CFG};

use crate::{
    PciIrqRequirement, binding_info_from_pci,
    virtio::block::{self, CONFIGURATION_CHANGE_INTERRUPT, QUEUE_INTERRUPT},
};

crate::model_register!(
    name: "VirtIO Block PCI",
    level: ProbeLevel::PostKernel,
    priority: ProbePriority::DEFAULT,
    probe_kinds: &[ProbeKind::Pci {
        on_probe: probe_pci,
    }],
);

/// Size of `struct virtio_pci_cap` without its optional `cap64` extension.
const VIRTIO_PCI_CAP_LEN: u8 = 16;

fn probe_pci(mut probe: ProbePci<'_>) -> Result<(), OnProbeError> {
    if !crate::pci::is_virtio_device_type(probe.endpoint(), DeviceType::Block) {
        return Err(OnProbeError::NotMatch);
    }
    let coherency = if probe.info().dma_coherent {
        DmaCoherency::Coherent
    } else {
        DmaCoherency::NonCoherent
    };
    block::ensure_coherent_dma(coherency)?;
    // The transport hand-off consumes the endpoint config space, so the ISR
    // window is resolved while the endpoint is still readable.
    let isr = isr_region(probe.endpoint())?;
    let isr = axklib::mmio::ioremap_raw(isr.0.into(), isr.1)
        .map_err(|err| OnProbeError::other(format!("virtio-blk PCI ISR mapping: {err:?}")))?;
    let transport = crate::pci::take_virtio_transport(probe.endpoint_mut(), DeviceType::Block)?;
    // The shared block runtime freezes geometry once queues become ready and
    // has no polling fallback, so a PCI function without a resolvable INTx
    // route cannot be driven.
    let binding = binding_info_from_pci(probe.info(), PciIrqRequirement::Required)?;
    block::register_transport_with_irq(
        probe.into_platform_device(),
        transport,
        binding,
        coherency,
        Box::new(VirtioBlockPciIrq { isr }),
    )?;
    log::info!("registered virtio-blk PCI device with mandatory IRQ binding");
    Ok(())
}

/// Resolves the assigned MMIO window backing the VirtIO ISR status byte.
///
/// VirtIO 1.2 section 4.1.4 requires an `ISR_CFG` vendor capability whose
/// region is a single read-to-clear status byte inside one of the device BARs.
fn isr_region(endpoint: &Endpoint) -> Result<(usize, usize), OnProbeError> {
    for capability in endpoint.capabilities() {
        let PciCapability::Vendor(address) = capability else {
            continue;
        };
        // Saturating offsets keep a corrupt capability pointer inside the
        // config-space window instead of wrapping into another field.
        let base = address.offset;
        if config_byte(endpoint, base.saturating_add(2)) < VIRTIO_PCI_CAP_LEN
            || config_byte(endpoint, base.saturating_add(3)) != VIRTIO_PCI_CAP_ISR_CFG
        {
            continue;
        }
        let bar = config_byte(endpoint, base.saturating_add(4));
        if bar >= 6 {
            return Err(OnProbeError::other(format!(
                "virtio-blk PCI ISR capability names invalid BAR {bar}"
            )));
        }
        let offset = config_word(endpoint, base.saturating_add(8)) as usize;
        let length = config_word(endpoint, base.saturating_add(12)) as usize;
        let window = endpoint.bar_mmio(bar).ok_or_else(|| {
            OnProbeError::other(format!(
                "virtio-blk PCI ISR capability points at BAR {bar} without a memory window"
            ))
        })?;
        let end = offset.checked_add(length);
        if length == 0 || end.is_none_or(|end| end > window.len()) {
            return Err(OnProbeError::other(format!(
                "virtio-blk PCI ISR capability [{offset:#x}, +{length:#x}) exceeds BAR {bar}"
            )));
        }
        return Ok((window.start + offset, length));
    }
    Err(OnProbeError::other(
        "virtio-blk PCI device has no ISR capability",
    ))
}

/// Reads one configuration-space byte; capabilities only guarantee that their
/// own dword-sized fields are 4-byte aligned.
fn config_byte(endpoint: &Endpoint, offset: u16) -> u8 {
    let word = endpoint.read(offset & !0b11);
    (word >> (u32::from(offset & 0b11) * 8)) as u8
}

/// Reads one dword-sized configuration-space field of a VirtIO capability.
fn config_word(endpoint: &Endpoint, offset: u16) -> u32 {
    endpoint.read(offset)
}

/// Hard IRQ endpoint owning the VirtIO PCI ISR status byte.
///
/// The ISR register is read-to-clear inside the device, so it has exactly one
/// reader: this endpoint. `Transport::ack_interrupt()` reads the same byte
/// through the transport's own mapping, so the block path must never call it
/// (it currently does not: `RawBlock` drives `VirtQueue` directly instead of
/// `VirtIOBlk`, which is the only helper that acknowledges through the
/// transport). A second reader would steal queue/config bits from one side and
/// can strand a completion behind a deasserted INTx line.
struct VirtioBlockPciIrq {
    isr: MmioRaw,
}

impl HardIrqHandler for VirtioBlockPciIrq {
    fn ack(&mut self) -> IrqAck {
        isr_irq_ack(u32::from(self.isr.read::<u8>(0)))
    }
}

fn isr_irq_ack(status: u32) -> IrqAck {
    if status == 0 {
        return IrqAck::spurious(0);
    }
    IrqAck::cleared(
        if status & QUEUE_INTERRUPT != 0 {
            IrqQueueMask::from_queue(0)
        } else {
            IrqQueueMask::none()
        },
        ControlEvent::new(0, u64::from(status & CONFIGURATION_CHANGE_INTERRUPT)),
    )
}
