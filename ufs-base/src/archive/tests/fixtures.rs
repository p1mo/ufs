//! Byte fixtures for the opt-in archive formats. ISO and XAR are built here.
//! UDF is a generated image (hivepack's test writer, physical 512-byte sectors,
//! one inline file). RAR is a stored RAR 5 archive: no compression algorithm.

use super::super::{Limits, expand_with, is_archive_bytes, is_archive_name};

#[cfg(feature = "iso")]
#[test]
fn reads_a_rock_ridge_iso() {
    let image = iso_with_file(b"hello.txt", b"hello-iso");
    assert!(is_archive_name("disc.iso"));
    let nodes = expand_with(&image, "disc.iso", false, &Limits::default()).unwrap();
    let hello = nodes
        .iter()
        .find(|n| n.path.ends_with("hello.txt"))
        .unwrap();
    assert_eq!(hello.bytes, b"hello-iso");
}

#[cfg(feature = "xar")]
#[test]
fn reads_an_uncompressed_xar() {
    let archive = xar_stored(&[("hello.txt", b"hello-xar")]);
    assert!(is_archive_bytes(&archive));
    let nodes = expand_with(&archive, "pack.xar", false, &Limits::default()).unwrap();
    assert_eq!(nodes.len(), 1);
    assert_eq!(nodes[0].path, "hello.txt");
    assert_eq!(nodes[0].bytes, b"hello-xar");
}

#[cfg(feature = "udf")]
#[test]
fn reads_a_physical_udf_image() {
    let image = include_bytes!("../../../tests/fixtures/hello.udf");
    assert!(is_archive_name("hello.udf"));
    let nodes = expand_with(image, "hello.udf", false, &Limits::default()).unwrap();
    let hello = nodes
        .iter()
        .find(|node| node.path.ends_with("hello.txt"))
        .expect("hello.txt");
    assert_eq!(hello.bytes, b"hello-udf");
}

#[cfg(feature = "rar")]
#[test]
fn reads_a_stored_rar5() {
    let archive = rar5_stored("hello.txt", b"hello-rar");
    assert!(is_archive_bytes(&archive));
    let nodes = expand_with(&archive, "pack.rar", false, &Limits::default()).unwrap();
    assert_eq!(nodes.len(), 1);
    assert_eq!(nodes[0].path, "hello.txt");
    assert_eq!(nodes[0].bytes, b"hello-rar");
}

#[cfg(feature = "iso")]
fn iso_with_file(name: &[u8], data: &[u8]) -> Vec<u8> {
    const BLOCK: usize = 2048;
    fn both32(v: u32) -> [u8; 8] {
        let mut b = [0; 8];
        b[..4].copy_from_slice(&v.to_le_bytes());
        b[4..].copy_from_slice(&v.to_be_bytes());
        b
    }
    fn su(sig: &[u8; 2], payload: &[u8]) -> Vec<u8> {
        let mut e = vec![sig[0], sig[1], (4 + payload.len()) as u8, 1];
        e.extend_from_slice(payload);
        e
    }
    fn px(mode: u32, ino: u32) -> Vec<u8> {
        let mut body = Vec::new();
        for v in [mode, 1, 0, 0, ino] {
            body.extend_from_slice(&both32(v));
        }
        su(b"PX", &body)
    }
    fn record(extent: u32, size: u32, flags: u8, name: &[u8], system_use: &[u8]) -> Vec<u8> {
        let pad = usize::from(name.len().is_multiple_of(2));
        let len = 33 + name.len() + pad + system_use.len();
        let mut r = vec![0u8; len];
        r[0] = len as u8;
        r[2..10].copy_from_slice(&both32(extent));
        r[10..18].copy_from_slice(&both32(size));
        r[18..25].copy_from_slice(&[120, 9, 13, 12, 26, 40, 0]);
        r[25] = flags;
        r[28..32].copy_from_slice(&[1, 0, 0, 1]);
        r[32] = name.len() as u8;
        r[33..33 + name.len()].copy_from_slice(name);
        let at = 33 + name.len() + pad;
        r[at..].copy_from_slice(system_use);
        r
    }

    // Sectors: 16 PVD, 17 terminator, 18 path table, 19 root directory, then the file.
    let file_at = 20u32;
    let mut out = vec![0u8; file_at as usize * BLOCK];
    out.extend_from_slice(data);
    let file_sectors = data.len().div_ceil(BLOCK).max(1);
    out.resize((file_at as usize + file_sectors) * BLOCK, 0);
    let volume_sectors = out.len() as u32 / BLOCK as u32;

    let mut root_su = su(b"SP", &[0xbe, 0xef, 0]);
    root_su.extend(px(0o40755, 1));
    let mut nm = vec![0];
    nm.extend_from_slice(name);
    let mut file_su = px(0o100644, 2);
    file_su.extend(su(b"NM", &nm));
    let records = [
        record(19, BLOCK as u32, 2, &[0], &root_su),
        record(19, BLOCK as u32, 2, &[1], &[]),
        record(file_at, data.len() as u32, 0, b"HELLO.TXT;1", &file_su),
    ]
    .concat();
    assert!(records.len() <= BLOCK);
    out[19 * BLOCK..19 * BLOCK + records.len()].copy_from_slice(&records);

    let mut pvd = vec![0u8; BLOCK];
    pvd[..7].copy_from_slice(b"\x01CD001\x01");
    pvd[8..72].fill(b' ');
    pvd[80..88].copy_from_slice(&both32(volume_sectors.max(26)));
    pvd[120..124].copy_from_slice(&[1, 0, 0, 1]);
    pvd[124..128].copy_from_slice(&[1, 0, 0, 1]);
    pvd[128..132].copy_from_slice(&[0, 8, 8, 0]);
    pvd[132..140].copy_from_slice(&both32(10));
    pvd[140..144].copy_from_slice(&18u32.to_le_bytes());
    pvd[156..190].copy_from_slice(&record(19, BLOCK as u32, 2, &[0], &[]));
    pvd[881] = 1;
    if out.len() < 26 * BLOCK {
        out.resize(26 * BLOCK, 0);
    }
    out[16 * BLOCK..17 * BLOCK].copy_from_slice(&pvd);
    out[17 * BLOCK..17 * BLOCK + 7].copy_from_slice(b"\xffCD001\x01");
    out
}

#[cfg(feature = "xar")]
fn xar_stored(files: &[(&str, &[u8])]) -> Vec<u8> {
    use std::io::Write;
    let mut toc = String::from("<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<xar>\n <toc>\n");
    let mut heap = Vec::new();
    for (i, (name, data)) in files.iter().enumerate() {
        toc.push_str(&format!(
            "  <file id=\"{}\"><name>{name}</name><type>file</type><mode>0644</mode>\
             <mtime>2020-09-13T12:26:40Z</mtime><data><offset>{}</offset>\
             <length>{}</length><size>{}</size>\
             <encoding style=\"application/octet-stream\"/></data></file>\n",
            i + 1,
            heap.len(),
            data.len(),
            data.len()
        ));
        heap.extend_from_slice(data);
    }
    toc.push_str(" </toc>\n</xar>\n");
    let raw = toc.as_bytes();
    let mut encoder = flate2::write::ZlibEncoder::new(Vec::new(), flate2::Compression::new(6));
    encoder.write_all(raw).expect("compress toc");
    let compressed = encoder.finish().expect("finish toc");
    let mut out = b"xar!".to_vec();
    out.extend(28u16.to_be_bytes());
    out.extend(1u16.to_be_bytes());
    out.extend((compressed.len() as u64).to_be_bytes());
    out.extend((raw.len() as u64).to_be_bytes());
    out.extend(0u32.to_be_bytes());
    out.extend(compressed);
    out.extend(heap);
    out
}

#[cfg(feature = "rar")]
fn rar5_stored(name: &str, data: &[u8]) -> Vec<u8> {
    const MAIN: &[u8] =
        b"Rar!\x1a\x07\x01\x00\x33\x92\xb5\xe5\x0a\x01\x05\x06\x00\x05\x01\x01\x80\x80\x00";
    const ATTRIBUTES: &[u8] = b"\xa4\x83\x02";
    const FILE_EXTRA: &[u8] = b"\x0a\x03\x13\x7e\x0e\xab\x5b\x56\xe9\x0e\x1a";
    const END: &[u8] = b"\x1d\x77\x56\x51\x03\x05\x04\x00";
    fn put_vint(out: &mut Vec<u8>, mut value: u64) {
        while value >= 0x80 {
            out.push(value as u8 | 0x80);
            value >>= 7;
        }
        out.push(value as u8);
    }
    let mut body = vec![2, 3];
    put_vint(&mut body, FILE_EXTRA.len() as u64);
    put_vint(&mut body, data.len() as u64);
    body.push(0);
    put_vint(&mut body, data.len() as u64);
    body.extend_from_slice(ATTRIBUTES);
    put_vint(&mut body, 0);
    body.push(1);
    put_vint(&mut body, name.len() as u64);
    body.extend_from_slice(name.as_bytes());
    body.extend_from_slice(FILE_EXTRA);
    let mut header = Vec::new();
    put_vint(&mut header, body.len() as u64);
    header.extend_from_slice(&body);
    let mut crc = flate2::Crc::new();
    crc.update(&header);
    let mut out = MAIN.to_vec();
    out.extend_from_slice(&crc.sum().to_le_bytes());
    out.extend_from_slice(&header);
    out.extend_from_slice(data);
    out.extend_from_slice(END);
    out
}
