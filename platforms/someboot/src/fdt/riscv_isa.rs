//! Boot-selected hart capabilities from RISC-V device-tree bindings.

use fdt_raw::{Fdt, Node};

use super::cpu_nodes_from_fdt;

pub(crate) fn all_cpus_have_svvptc(
    fdt: Option<Fdt<'_>>,
    hardware_ids: impl IntoIterator<Item = usize>,
) -> bool {
    let Some(fdt) = fdt else {
        return false;
    };
    let mut any = false;
    for hardware_id in hardware_ids {
        any = true;
        let mut matches = cpu_nodes_from_fdt(fdt.clone()).filter(|node| {
            node.reg()
                .and_then(|mut regs| regs.next())
                .is_some_and(|reg| reg.address == hardware_id as u64)
        });
        let Some(node) = matches.next() else {
            return false;
        };
        if matches.next().is_some() || !has_svvptc(node) {
            return false;
        }
    }
    any
}

fn has_svvptc(node: Node<'_>) -> bool {
    if let Some(property) = node.find_property("riscv,isa-extensions") {
        let Some(bytes) = property.as_slice().strip_suffix(&[0]) else {
            return false;
        };
        let mut found = false;
        for extension in bytes.split(|&byte| byte == 0) {
            if !valid_name(extension) {
                return false;
            }
            found |= extension == b"svvptc";
        }
        return found;
    }
    let Some(property) = node.find_property("riscv,isa") else {
        return false;
    };
    let Some(bytes) = property.as_slice().strip_suffix(&[0]) else {
        return false;
    };
    let Ok(isa) = core::str::from_utf8(bytes) else {
        return false;
    };
    let Some(isa) = isa.strip_prefix("rv64") else {
        return false;
    };
    let mut extensions = isa.split('_');
    let Some(base) = extensions.next() else {
        return false;
    };
    if !base.starts_with(['i', 'g']) || !valid_name(base.as_bytes()) {
        return false;
    }
    let mut found = false;
    for extension in extensions {
        if !valid_name(extension.as_bytes()) {
            return false;
        }
        found |= matches!(extension, "svvptc" | "svvptc1p0");
    }
    found
}

fn valid_name(name: &[u8]) -> bool {
    !name.is_empty()
        && name
            .iter()
            .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit())
}

#[cfg(test)]
mod tests {
    use alloc::format;

    use fdt_edit::{Fdt as EditFdt, Node, Property};

    use super::*;

    fn fixture(property: &str, cpus: &[(u32, Option<&[u8]>)]) -> EditFdt {
        let mut fdt = EditFdt::new();
        let root = fdt.root_id();
        let parent = fdt.add_node(root, Node::new("cpus"));
        let node = fdt.node_mut(parent).unwrap();
        node.set_property(Property::new("#address-cells", 1u32.to_be_bytes().to_vec()));
        node.set_property(Property::new("#size-cells", 0u32.to_be_bytes().to_vec()));
        for (index, (id, value)) in cpus.iter().enumerate() {
            let node = fdt.add_node(parent, Node::new(&format!("cpu@{index:x}")));
            let node = fdt.node_mut(node).unwrap();
            node.set_property(Property::new("device_type", b"cpu\0".to_vec()));
            node.set_property(Property::new("reg", id.to_be_bytes().to_vec()));
            if let Some(value) = value {
                node.set_property(Property::new(property, value.to_vec()));
            }
        }
        fdt
    }

    fn supports(fdt: &EditFdt, ids: &[usize]) -> bool {
        let bytes = fdt.encode();
        let raw = Fdt::from_bytes(bytes.as_ref()).unwrap();
        all_cpus_have_svvptc(Some(raw), ids.iter().copied())
    }

    #[test]
    fn optimization_requires_every_selected_hart() {
        let advertised = b"i\0svvptc\0".as_slice();
        let fdt = fixture(
            "riscv,isa-extensions",
            &[(16, Some(advertised)), (32, Some(advertised))],
        );
        assert!(supports(&fdt, &[32, 16]));
        assert!(!supports(&fdt, &[]));
        assert!(!supports(&fdt, &[16, 48]));

        for missing in [None, Some(b"i\0".as_slice())] {
            let fdt = fixture(
                "riscv,isa-extensions",
                &[(16, Some(advertised)), (32, missing)],
            );
            assert!(supports(&fdt, &[16]));
            assert!(!supports(&fdt, &[16, 32]));
        }
        let ambiguous = fixture(
            "riscv,isa-extensions",
            &[(16, Some(advertised)), (16, Some(advertised))],
        );
        assert!(!supports(&ambiguous, &[16]));

        let mut disabled = fdt;
        let cpu = disabled.get_by_path_id("/cpus/cpu@1").unwrap();
        disabled
            .node_mut(cpu)
            .unwrap()
            .set_property(Property::new("status", b"disabled\0".to_vec()));
        assert!(supports(&disabled, &[16]));
        assert!(!supports(&disabled, &[16, 32]));
        assert!(!all_cpus_have_svvptc(None, [16]));
    }

    #[test]
    fn advertisement_is_exact_and_prefers_the_standard_property() {
        let lists: &[(&[u8], bool)] = &[
            (b"i\0svvptc\0", true),
            (b"i\0svvptc", false),
            (b"i\0\0svvptc\0", false),
            (b"i\0xsvvptc\0", false),
            (b"i\0svvptcx\0", false),
            (b"svvptc\0z\xff\0", false),
        ];
        for &(value, expected) in lists {
            let fdt = fixture("riscv,isa-extensions", &[(16, Some(value))]);
            assert_eq!(supports(&fdt, &[16]), expected, "{value:?}");
        }
        let legacy: &[(&[u8], bool)] = &[
            (b"rv64imafdc_svvptc\0", true),
            (b"rv64i_svvptc1p0\0", true),
            (b"rv64i_svvptc1p1\0", false),
            (b"rv64i_xsvvptc\0", false),
            (b"rv64i_svvptcx\0", false),
            (b"rv32i_svvptc\0", false),
            (b"rv64i_svvptc", false),
        ];
        for &(value, expected) in legacy {
            let fdt = fixture("riscv,isa", &[(16, Some(value))]);
            assert_eq!(supports(&fdt, &[16]), expected, "{value:?}");
        }
        let mut conflicting = fixture("riscv,isa-extensions", &[(16, Some(b"i\0"))]);
        let cpu = conflicting.get_by_path_id("/cpus/cpu@0").unwrap();
        conflicting
            .node_mut(cpu)
            .unwrap()
            .set_property(Property::new("riscv,isa", b"rv64i_svvptc\0".to_vec()));
        assert!(!supports(&conflicting, &[16]));
    }
}
