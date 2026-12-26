//! The memory in which UEFI keeps its settings: an empty one, or one with the
//! keys of Secure Boot already in it. QEMU has the firmware but no such file
//! for x86, and a firmware without keys never checks a signature.
//!
//! Layout of a 4 MB build of OVMF: 0x84000 bytes, first the variables
//! (0x40000), then the space to rewrite them safely.

const SIZE: usize = 0x84000;
const VARS: usize = 0x40000;
/// the part of the volume's header before the variables
const HEAD: usize = 0x48;
const STORE_HEAD: usize = 28;

type Guid = [u8; 16];

/// `a-b-c-d-e` as the firmware writes it: the first three little-endian.
fn guid(s: &str) -> Guid {
    let h: Vec<u8> = s.replace('-', "").as_bytes().chunks(2).map(|c| u8::from_str_radix(std::str::from_utf8(c).unwrap(), 16).unwrap()).collect();
    let mut g: Guid = h.try_into().unwrap();
    g[0..4].reverse();
    g[4..6].reverse();
    g[6..8].reverse();
    g
}

const GLOBAL: &str = "8be4df61-93ca-11d2-aa0d-00e098032b8c";
const SECURITY: &str = "d719b2cb-3d3a-4596-a3bc-dad00e67656f";
const ENABLE: &str = "f0a30bc7-af08-4556-99c4-001009c93a44";
const X509: &str = "a5c059a1-94e4-4aa7-87b5-ab155c2bf072";
/// whose keys they are
const MICROSOFT: &str = "77fa9abd-0359-4d32-bd60-28f4e78f784b";

const PK: &[u8] = include_bytes!("../data/keys/pk.der");
const KEK: [&[u8]; 2] = [include_bytes!("../data/keys/kek-2011.der"), include_bytes!("../data/keys/kek-2023.der")];
/// what Windows and the loaders (shim) of Linux systems are signed with
const DB: [&[u8]; 4] = [
    include_bytes!("../data/keys/db-windows-2011.der"), include_bytes!("../data/keys/db-windows-2023.der"),
    include_bytes!("../data/keys/db-uefi-2011.der"), include_bytes!("../data/keys/db-uefi-2023.der"),
];

/// EFI_SIGNATURE_LISTs with a certificate each.
fn certificates(certs: &[&[u8]]) -> Vec<u8> {
    let mut v = vec![];
    for c in certs {
        let one = 16 + c.len() as u32;
        v.extend(guid(X509));
        v.extend((28 + one).to_le_bytes());
        v.extend(0u32.to_le_bytes());
        v.extend(one.to_le_bytes());
        v.extend(guid(MICROSOFT));
        v.extend(*c);
    }
    v
}

/// AUTHENTICATED_VARIABLE_HEADER, the name and the value.
fn variable(name: &str, vendor: &str, attributes: u32, data: &[u8]) -> Vec<u8> {
    let name: Vec<u8> = name.encode_utf16().chain([0]).flat_map(u16::to_le_bytes).collect();
    let mut v = vec![0xaa, 0x55, 0x3f, 0];
    v.extend(attributes.to_le_bytes());
    v.extend(0u64.to_le_bytes()); // count
    // signed at 2024-01-01: an update of the keys has to be newer
    let signed = if attributes & 0x20 != 0 { [0xe8, 0x07, 1, 1, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0] } else { [0u8; 16] };
    v.extend(signed);
    v.extend(0u32.to_le_bytes()); // index of the key
    v.extend((name.len() as u32).to_le_bytes());
    v.extend((data.len() as u32).to_le_bytes());
    v.extend(guid(vendor));
    v.extend(name);
    v.extend(data);
    while v.len() % 4 != 0 {
        v.push(0xff);
    }
    v
}

fn crc32(data: &[u8]) -> u32 {
    !data.iter().fold(!0u32, |c, b| (0..8).fold(c ^ *b as u32, |c, _| if c & 1 != 0 { c >> 1 ^ 0xedb8_8320 } else { c >> 1 }))
}

pub fn variables(secure: bool) -> Vec<u8> {
    let mut f = vec![0xffu8; SIZE];
    // EFI_FIRMWARE_VOLUME_HEADER
    let mut h = vec![0u8; 16];
    h.extend(guid("fff12b8d-7696-4c8b-a985-2747075b4f50"));
    h.extend((SIZE as u64).to_le_bytes());
    h.extend(b"_FVH");
    h.extend(0x0004_feffu32.to_le_bytes());
    h.extend((HEAD as u16).to_le_bytes());
    h.extend([0, 0, 0, 0, 0, 2]); // checksum, no other header, revision
    h.extend(((SIZE / 0x1000) as u32).to_le_bytes());
    h.extend(0x1000u32.to_le_bytes());
    h.extend([0; 8]);
    let sum = h.chunks(2).fold(0u16, |s, c| s.wrapping_add(u16::from_le_bytes([c[0], c[1]])));
    h[50..52].copy_from_slice(&0u16.wrapping_sub(sum).to_le_bytes());
    // the store: formatted, healthy
    h.extend(guid("aaf32c78-947b-439a-a180-2e144ec37792"));
    h.extend(((VARS - HEAD) as u32).to_le_bytes());
    h.extend([0x5a, 0xfe, 0, 0, 0, 0, 0, 0]);
    debug_assert_eq!(h.len(), HEAD + STORE_HEAD);
    if secure {
        // kept, for the firmware and the system, changed only with a signature
        let signed = 0x27;
        h.extend(variable("PK", GLOBAL, signed, &certificates(&[PK])));
        h.extend(variable("KEK", GLOBAL, signed, &certificates(&KEK)));
        h.extend(variable("db", SECURITY, signed, &certificates(&DB)));
        h.extend(variable("SecureBootEnable", ENABLE, 3, &[1]));
    }
    f[..h.len()].copy_from_slice(&h);
    // EFI_FAULT_TOLERANT_WORKING_BLOCK_HEADER, its checksum without itself
    let mut w = guid("9e58292b-7c68-497d-a0ce-6500fd9f1b95").to_vec();
    w.extend([0xff; 8]);
    w.extend(0xfe0u64.to_le_bytes());
    let crc = crc32(&w);
    w[16..20].copy_from_slice(&crc.to_le_bytes());
    w[20] = 0xfe;
    f[0x41000..0x41000 + w.len()].copy_from_slice(&w);
    f
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn layout() {
        assert_eq!(crc32(b"123456789"), 0xcbf4_3926);
        for secure in [false, true] {
            let v = variables(secure);
            assert_eq!(v.len(), 540672);
            assert_eq!(v[..HEAD].chunks(2).fold(0u16, |s, c| s.wrapping_add(u16::from_le_bytes([c[0], c[1]]))), 0);
            assert_eq!(&v[40..44], b"_FVH");
            // the checksum OVMF itself has in its empty file
            assert_eq!(&v[0x41010..0x41014], &[0x2c, 0xaf, 0x2c, 0x64]);
            assert_eq!(v[HEAD + STORE_HEAD] == 0xaa, secure);
            assert!(v[0x42000..].iter().all(|b| *b == 0xff));
        }
    }
}
