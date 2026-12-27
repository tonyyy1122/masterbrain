//! Puts the icon into the Windows program. The linker takes a file of resources as
//! it is, so no other tool is needed for it.

use std::path::Path;

fn main() {
    println!("cargo:rerun-if-changed=packaging/icon.ico");
    if std::env::var("CARGO_CFG_TARGET_ENV").as_deref() != Ok("msvc") {
        return;
    }
    let ico = std::fs::read("packaging/icon.ico").expect("packaging/icon.ico");
    let out = Path::new(&std::env::var("OUT_DIR").expect("OUT_DIR")).join("icon.res");
    std::fs::write(&out, resources(&ico)).expect("icon.res");
    println!("cargo:rustc-link-arg-bins={}", out.display());
}

/// Each picture of the .ico file as a resource of its own (RT_ICON, 3), and after
/// them the list of them (RT_GROUP_ICON, 14), which is the icon.
fn resources(ico: &[u8]) -> Vec<u8> {
    let number = |at: usize| u32::from_le_bytes(ico[at..at + 4].try_into().unwrap()) as usize;
    let mut out = resource(0, 0, &[]);
    let mut list = ico[..6].to_vec();
    for i in 0..u16::from_le_bytes([ico[4], ico[5]]) {
        let entry = 6 + 16 * usize::from(i);
        let (size, at) = (number(entry + 8), number(entry + 12));
        out.extend(resource(3, i + 1, &ico[at..at + size]));
        list.extend(&ico[entry..entry + 12]);
        list.extend((i + 1).to_le_bytes());
    }
    out.extend(resource(14, 1, &list));
    out
}

fn resource(kind: u16, id: u16, data: &[u8]) -> Vec<u8> {
    let mut out = vec![];
    out.extend((data.len() as u32).to_le_bytes());
    out.extend(32u32.to_le_bytes());
    for n in [0xffff, kind, 0xffff, id] {
        out.extend(n.to_le_bytes());
    }
    // Version, flags, language, version and characteristics: nothing to say.
    out.extend([0; 16]);
    out.extend(data);
    out.resize(out.len().next_multiple_of(4), 0);
    out
}
