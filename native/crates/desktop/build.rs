//! Embeds the application icon into the Windows executable.
//!
//! The icon file is converted into a compiled resource (`.res`: one `RT_ICON` per image and
//! the `RT_GROUP_ICON` directory as resource 1) and passed to the MSVC linker, so no resource
//! compiler is needed. Explorer, shortcuts and the taskbar show resource 1, and GPUI loads it
//! as the window icon.

use std::{env, fs, path::PathBuf};

const ICON: &str = "../ui/assets/brand/octorust.ico";
const RT_ICON: u16 = 3;
const RT_GROUP_ICON: u16 = 14;
const LANGUAGE: u16 = 0x0409;
// MOVEABLE | PURE | DISCARDABLE, as resource compilers mark icons.
const FLAGS: u16 = 0x1030;

fn main() {
    println!("cargo:rerun-if-changed={ICON}");
    let windows = env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows");
    let msvc = env::var("CARGO_CFG_TARGET_ENV").as_deref() == Ok("msvc");
    if !windows || !msvc {
        return;
    }
    let icon = fs::read(ICON).expect("read the application icon");
    let res = PathBuf::from(env::var("OUT_DIR").unwrap()).join("app-icon.res");
    fs::write(&res, resource_file(&icon)).expect("write the icon resource");
    println!("cargo:rustc-link-arg-bins={}", res.display());
}

fn u16_at(bytes: &[u8], at: usize) -> u16 {
    u16::from_le_bytes([bytes[at], bytes[at + 1]])
}

fn u32_at(bytes: &[u8], at: usize) -> u32 {
    u32::from_le_bytes(bytes[at..at + 4].try_into().unwrap())
}

/// Builds a `.res` file from an `.ico`: each image becomes an icon resource and the
/// directory, with resource ids in place of file offsets, becomes group icon 1.
fn resource_file(icon: &[u8]) -> Vec<u8> {
    assert!(
        icon.len() >= 6 && u16_at(icon, 0) == 0 && u16_at(icon, 2) == 1,
        "{ICON} is not an icon file"
    );
    let count = u16_at(icon, 4);
    let mut out = Vec::new();
    // A .res file starts with an empty resource.
    entry(&mut out, 0, 0, 0, 0, &[]);
    let mut group = Vec::new();
    group.extend_from_slice(&0u16.to_le_bytes());
    group.extend_from_slice(&1u16.to_le_bytes());
    group.extend_from_slice(&count.to_le_bytes());
    for index in 0..count {
        let at = 6 + 16 * usize::from(index);
        let header = &icon[at..at + 16];
        let size = u32_at(header, 8) as usize;
        let offset = u32_at(header, 12) as usize;
        let image = &icon[offset..offset + size];
        let id = index + 1;
        entry(&mut out, RT_ICON, id, FLAGS, LANGUAGE, image);
        // Width, height, colours, reserved, planes and bit count as in the file.
        group.extend_from_slice(&header[..12]);
        group.extend_from_slice(&id.to_le_bytes());
    }
    entry(&mut out, RT_GROUP_ICON, 1, FLAGS, LANGUAGE, &group);
    out
}

/// Appends one resource with an ordinal type and name, padded to a 4-byte boundary.
fn entry(out: &mut Vec<u8>, kind: u16, name: u16, flags: u16, language: u16, data: &[u8]) {
    out.extend_from_slice(&(data.len() as u32).to_le_bytes());
    out.extend_from_slice(&32u32.to_le_bytes());
    for ordinal in [kind, name] {
        out.extend_from_slice(&0xFFFFu16.to_le_bytes());
        out.extend_from_slice(&ordinal.to_le_bytes());
    }
    out.extend_from_slice(&0u32.to_le_bytes()); // data version
    out.extend_from_slice(&flags.to_le_bytes());
    out.extend_from_slice(&language.to_le_bytes());
    out.extend_from_slice(&0u32.to_le_bytes()); // version
    out.extend_from_slice(&0u32.to_le_bytes()); // characteristics
    out.extend_from_slice(data);
    while !out.len().is_multiple_of(4) {
        out.push(0);
    }
}
