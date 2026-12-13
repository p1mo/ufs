//! Readers for cpio, ISO 9660, XAR, UDF and RAR, each behind its own Cargo feature.
//!
//! These formats use the same `hivepack` crate as zip, tar and 7z. They are not
//! part of the default `archives` set.

#[cfg(any(feature = "cpio", feature = "iso", feature = "xar", feature = "udf"))]
use std::io::Cursor;
#[cfg(any(feature = "cpio", feature = "iso", feature = "xar"))]
use std::io::Read;

#[cfg(any(feature = "cpio", feature = "iso", feature = "xar"))]
use super::read_declared;
use super::{ArchiveError, Ctx, Member, account, corrupt, sanitize};

#[cfg(any(feature = "cpio", feature = "iso", feature = "xar"))]
fn take_file(
    members: &mut Vec<Member>,
    ctx: &mut Ctx<'_>,
    raw_path: &[u8],
    declared: u64,
    reader: &mut dyn Read,
) -> Result<(), ArchiveError> {
    let path = sanitize(&String::from_utf8_lossy(raw_path))?;
    account(ctx, declared)?;
    let bytes = read_declared(reader, declared, ctx.limits)?;
    members.push(Member { path, bytes });
    if members.len() > ctx.limits.max_files {
        return Err(ArchiveError::TooMany {
            limit: ctx.limits.max_files,
        });
    }
    Ok(())
}

#[cfg(feature = "cpio")]
pub(super) fn read_cpio(bytes: &[u8], ctx: &mut Ctx<'_>) -> Result<Vec<Member>, ArchiveError> {
    use hivepack::cpio::{AE_IFREG, Reader};
    let mut reader = Reader::new(Cursor::new(bytes));
    let mut members = Vec::new();
    while let Some(header) = reader.next().map_err(corrupt)? {
        if header.file_type() != AE_IFREG {
            continue;
        }
        take_file(&mut members, ctx, &header.path, header.size, &mut reader)?;
    }
    Ok(members)
}

#[cfg(feature = "iso")]
pub(super) fn read_iso(bytes: &[u8], ctx: &mut Ctx<'_>) -> Result<Vec<Member>, ArchiveError> {
    use hivepack::iso::{AE_IFREG, Reader};
    let mut reader = Reader::seekable(Cursor::new(bytes));
    let mut members = Vec::new();
    while let Some(header) = reader.next().map_err(corrupt)? {
        // `size` is None for a hard link, whose data belongs to the entry before it.
        let (Some(path), Some(size)) = (header.path.as_deref(), header.size) else {
            continue;
        };
        if header.file_type() != AE_IFREG {
            continue;
        }
        take_file(&mut members, ctx, path, size, &mut reader)?;
    }
    Ok(members)
}

#[cfg(feature = "xar")]
pub(super) fn read_xar(bytes: &[u8], ctx: &mut Ctx<'_>) -> Result<Vec<Member>, ArchiveError> {
    use hivepack::xar::{AE_IFREG, Reader};
    let mut reader = Reader::seekable(Cursor::new(bytes));
    let mut members = Vec::new();
    while let Some(header) = reader.next().map_err(corrupt)? {
        let Some(path) = header.path.as_deref() else {
            continue;
        };
        if header.file_type() != AE_IFREG {
            continue;
        }
        take_file(&mut members, ctx, path, header.size, &mut reader)?;
    }
    Ok(members)
}

#[cfg(feature = "udf")]
pub(super) fn read_udf(bytes: &[u8], ctx: &mut Ctx<'_>) -> Result<Vec<Member>, ArchiveError> {
    use hivepack::udf::{Node, Udf, VType};
    const MAX_DIRECTORIES: usize = 100_000; // bounds a loop in a damaged volume
    let mut udf = Udf::open(Cursor::new(bytes)).map_err(corrupt)?;
    let mut members = Vec::new();
    let mut pending: Vec<(String, Node)> = vec![(String::new(), udf.root().clone())];
    let mut visited = 0usize;
    while let Some((prefix, directory)) = pending.pop() {
        visited += 1;
        if visited > MAX_DIRECTORIES {
            return Err(ArchiveError::TooMany {
                limit: MAX_DIRECTORIES,
            });
        }
        let entries: Vec<_> = udf
            .read_dir(&directory)
            .map_err(corrupt)?
            .collect::<Result<_, _>>()
            .map_err(corrupt)?;
        for entry in entries {
            if entry.is_parent() || entry.name == b"." {
                continue;
            }
            let name = String::from_utf8_lossy(&entry.name).into_owned();
            let path = if prefix.is_empty() {
                name
            } else {
                format!("{prefix}/{name}")
            };
            let node = udf.node(entry.icb).map_err(corrupt)?;
            let stat = udf.stat(&node);
            match stat.kind {
                VType::VDIR => pending.push((path, node)),
                VType::VREG => {
                    let size = stat.size;
                    account(ctx, size)?; // also checks max_member
                    let wanted = usize::try_from(size).map_err(|_| ArchiveError::TooLarge {
                        what: "archive member",
                        limit: ctx.limits.max_member,
                    })?;
                    let mut data = Vec::new();
                    data.try_reserve(wanted)
                        .map_err(|_| ArchiveError::Corrupt("out of memory".into()))?;
                    let mut buffer = vec![0u8; 64 * 1024];
                    let mut offset = 0u64;
                    while offset < size {
                        let read = udf.read_at(&node, offset, &mut buffer).map_err(corrupt)?;
                        if read == 0 {
                            return Err(ArchiveError::Corrupt("truncated archive member".into()));
                        }
                        let take = read.min(usize::try_from(size - offset).unwrap_or(read));
                        data.extend_from_slice(&buffer[..take]);
                        offset += take as u64;
                    }
                    members.push(Member {
                        path: sanitize(&path)?,
                        bytes: data,
                    });
                    if members.len() > ctx.limits.max_files {
                        return Err(ArchiveError::TooMany {
                            limit: ctx.limits.max_files,
                        });
                    }
                }
                _ => {}
            }
        }
    }
    members.sort_by(|a, b| a.path.cmp(&b.path));
    Ok(members)
}

#[cfg(feature = "rar")]
pub(super) fn read_rar(bytes: &[u8], ctx: &mut Ctx<'_>) -> Result<Vec<Member>, ArchiveError> {
    use hivepack::rar::{Archive, Extract, HEAD_FILE, name};
    let mut archive = Archive::open(bytes, true).map_err(corrupt)?;
    let mut extract = Extract::new();
    // The dictionary an entry asks for is allocated before it is unpacked: bind it to the limit.
    extract.win_size_limit = ctx.limits.max_decoder_memory;
    let mut members: Vec<Member> = Vec::new();
    let mut failure: Option<ArchiveError> = None;
    loop {
        let header_size = archive.read_header().map_err(corrupt)?;
        let is_file = archive.cur_header_type == HEAD_FILE && !archive.file_head.dir;
        let mut current: Option<(String, Vec<u8>)> = None;
        if is_file {
            let declared = u64::try_from(archive.file_head.unp_size).unwrap_or(u64::MAX);
            let raw = name::to_string_lossy(&archive.file_head.file_name);
            match sanitize(&raw).and_then(|path| account(ctx, declared).map(|()| path)) {
                Ok(path) => current = Some((path, Vec::new())),
                Err(err) => {
                    failure = Some(err);
                    break;
                }
            }
        }
        let limit = ctx.limits.max_member;
        let go_on = extract
            .current_file(&mut archive, header_size, &mut |data| {
                if let Some((_, buffer)) = current.as_mut() {
                    if buffer.len() as u64 + data.len() as u64 > limit {
                        return Err(std::io::Error::other(super::EXPAND_CAP_MSG));
                    }
                    buffer.extend_from_slice(data);
                }
                Ok(())
            })
            .map_err(corrupt);
        if extract.dictionary_too_large {
            failure = Some(ArchiveError::TooLarge {
                what: "rar decoder memory",
                limit: ctx.limits.max_decoder_memory,
            });
            break;
        }
        let go_on = match go_on {
            Ok(value) => value,
            Err(ArchiveError::Corrupt(message)) if message.contains(super::EXPAND_CAP_MSG) => {
                failure = Some(ArchiveError::TooLarge {
                    what: "archive member",
                    limit: ctx.limits.max_member,
                });
                break;
            }
            Err(err) => {
                failure = Some(err);
                break;
            }
        };
        if let Some((path, bytes)) = current {
            members.push(Member { path, bytes });
            if members.len() > ctx.limits.max_files {
                failure = Some(ArchiveError::TooMany {
                    limit: ctx.limits.max_files,
                });
                break;
            }
        }
        if !go_on {
            break;
        }
    }
    match failure {
        Some(err) => Err(err),
        None => Ok(members),
    }
}
