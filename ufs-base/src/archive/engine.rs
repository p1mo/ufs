//! Format readers. Every format is hivepack, behind its Cargo feature:
//! `zip`, `tar` (also gzip and xz), `tar-bz2`, `tar-zst`, `sevenz`, and the
//! optional `cpio`, `iso`, `xar`, `udf`, `rar`.

#[cfg(any(
    feature = "cpio",
    feature = "iso",
    feature = "xar",
    feature = "udf",
    feature = "rar"
))]
mod extra;

#[cfg(all(
    test,
    feature = "zip",
    feature = "tar",
    feature = "sevenz",
    feature = "tar-bz2",
    feature = "tar-zst"
))]
use std::io;
#[cfg(any(feature = "tar", feature = "sevenz"))]
use std::io::Cursor;
#[cfg(any(
    feature = "zip",
    feature = "tar",
    feature = "sevenz",
    feature = "cpio",
    feature = "iso",
    feature = "xar",
))]
use std::io::Read;

#[cfg(feature = "tar")]
use super::TAR_BLOCK;
use super::{ArchiveError, Kind, Limits, Node, detect, is_archive_bytes};

pub(super) fn corrupt(err: impl std::fmt::Display) -> ArchiveError {
    ArchiveError::Corrupt(err.to_string())
}

/// Text of the I/O error a size-capped decoder raises; mapped back to
/// [`ArchiveError::TooLarge`] in `read_one`.
const EXPAND_CAP_MSG: &str = "archive expansion size cap reached";

/// Running state of one expand.
pub(super) struct Ctx<'a> {
    pub(super) limits: &'a Limits,
    pub(super) total: u64,
}

pub(super) fn expand_into(
    bytes: &[u8],
    hint: &str,
    prefix: &str,
    archive_entry: bool,
    depth: u32,
    ctx: &mut Ctx<'_>,
    out: &mut Vec<Node>,
) -> Result<(), ArchiveError> {
    let members = read_one(bytes, hint, ctx)?;
    for member in members {
        let path = join_path(prefix, &member.path);
        let nested = ctx.limits.nesting.allows(depth) && is_archive_bytes(&member.bytes);
        if nested {
            expand_into(
                &member.bytes,
                &path,
                &path,
                archive_entry,
                depth + 1,
                ctx,
                out,
            )?;
            if archive_entry {
                push_node(out, ctx.limits, path, member.bytes)?;
            }
        } else {
            push_node(out, ctx.limits, path, member.bytes)?;
        }
    }
    Ok(())
}

fn push_node(
    out: &mut Vec<Node>,
    limits: &Limits,
    path: String,
    bytes: Vec<u8>,
) -> Result<(), ArchiveError> {
    out.push(Node { path, bytes });
    if out.len() > limits.max_files {
        return Err(ArchiveError::TooMany {
            limit: limits.max_files,
        });
    }
    Ok(())
}

struct Member {
    path: String,
    bytes: Vec<u8>,
}

fn read_one(bytes: &[u8], hint: &str, ctx: &mut Ctx<'_>) -> Result<Vec<Member>, ArchiveError> {
    if bytes.len() as u64 > ctx.limits.max_compressed {
        return Err(ArchiveError::TooLarge {
            what: "compressed archive",
            limit: ctx.limits.max_compressed,
        });
    }
    let result = read_kind(bytes, hint, ctx);
    match result {
        Err(ArchiveError::Corrupt(message)) if message.contains(EXPAND_CAP_MSG) => {
            Err(ArchiveError::TooLarge {
                what: "expanded archive",
                limit: ctx.limits.max_total,
            })
        }
        other => other,
    }
}

fn read_kind(bytes: &[u8], hint: &str, ctx: &mut Ctx<'_>) -> Result<Vec<Member>, ArchiveError> {
    match detect(bytes, hint)? {
        Kind::Zip => zip(bytes, ctx),
        Kind::Tar => tar_plain(bytes, ctx),
        Kind::TarGz => tar_gz(bytes, ctx),
        Kind::TarXz => tar_xz(bytes, ctx),
        Kind::TarBz2 => tar_bz2(bytes, ctx),
        Kind::TarZst => tar_zst(bytes, ctx),
        Kind::SevenZ => sevenz(bytes, ctx),
        Kind::Cpio => cpio(bytes, ctx),
        Kind::Iso => iso(bytes, ctx),
        Kind::Xar => xar(bytes, ctx),
        Kind::Udf => udf(bytes, ctx),
        Kind::Rar => rar(bytes, ctx),
    }
}

#[cfg(feature = "zip")]
fn zip(bytes: &[u8], ctx: &mut Ctx<'_>) -> Result<Vec<Member>, ArchiveError> {
    read_zip(bytes, ctx)
}

#[cfg(not(feature = "zip"))]
fn zip(_bytes: &[u8], _ctx: &mut Ctx<'_>) -> Result<Vec<Member>, ArchiveError> {
    Err(Kind::Zip.disabled())
}

#[cfg(feature = "tar")]
fn tar_plain(bytes: &[u8], ctx: &mut Ctx<'_>) -> Result<Vec<Member>, ArchiveError> {
    read_tar(bytes, ctx)
}

#[cfg(feature = "tar")]
fn tar_gz(bytes: &[u8], ctx: &mut Ctx<'_>) -> Result<Vec<Member>, ArchiveError> {
    let decoded = gunzip(bytes, ctx.limits.max_total, false)?;
    read_tar(&decoded, ctx)
}

#[cfg(feature = "tar")]
fn tar_xz(bytes: &[u8], ctx: &mut Ctx<'_>) -> Result<Vec<Member>, ArchiveError> {
    let decoded = unxz(
        bytes,
        ctx.limits.max_total,
        ctx.limits.max_decoder_memory,
        false,
    )?;
    read_tar(&decoded, ctx)
}

#[cfg(not(feature = "tar"))]
fn tar_plain(_bytes: &[u8], _ctx: &mut Ctx<'_>) -> Result<Vec<Member>, ArchiveError> {
    Err(Kind::Tar.disabled())
}

#[cfg(not(feature = "tar"))]
fn tar_gz(_bytes: &[u8], _ctx: &mut Ctx<'_>) -> Result<Vec<Member>, ArchiveError> {
    Err(Kind::TarGz.disabled())
}

#[cfg(not(feature = "tar"))]
fn tar_xz(_bytes: &[u8], _ctx: &mut Ctx<'_>) -> Result<Vec<Member>, ArchiveError> {
    Err(Kind::TarXz.disabled())
}

#[cfg(feature = "tar-bz2")]
fn tar_bz2(bytes: &[u8], ctx: &mut Ctx<'_>) -> Result<Vec<Member>, ArchiveError> {
    let decoded = unbz2(bytes, ctx.limits.max_total, false)?;
    read_tar(&decoded, ctx)
}

#[cfg(not(feature = "tar-bz2"))]
fn tar_bz2(_bytes: &[u8], _ctx: &mut Ctx<'_>) -> Result<Vec<Member>, ArchiveError> {
    Err(Kind::TarBz2.disabled())
}

#[cfg(feature = "tar-zst")]
fn tar_zst(bytes: &[u8], ctx: &mut Ctx<'_>) -> Result<Vec<Member>, ArchiveError> {
    let decoded = unzst(
        bytes,
        ctx.limits.max_total,
        zstd_window_bytes(ctx.limits.max_decoder_memory),
        false,
    )?;
    read_tar(&decoded, ctx)
}

#[cfg(not(feature = "tar-zst"))]
fn tar_zst(_bytes: &[u8], _ctx: &mut Ctx<'_>) -> Result<Vec<Member>, ArchiveError> {
    Err(Kind::TarZst.disabled())
}

/// Largest zstd window (a power of two) that fits in `max_memory` bytes.
#[cfg(feature = "tar-zst")]
fn zstd_window_bytes(max_memory: u64) -> usize {
    let log = (63 - max_memory.max(1024).leading_zeros()).clamp(10, 31);
    1usize << log
}

#[cfg(feature = "sevenz")]
fn sevenz(bytes: &[u8], ctx: &mut Ctx<'_>) -> Result<Vec<Member>, ArchiveError> {
    read_7z(bytes, ctx)
}

#[cfg(not(feature = "sevenz"))]
fn sevenz(_bytes: &[u8], _ctx: &mut Ctx<'_>) -> Result<Vec<Member>, ArchiveError> {
    Err(Kind::SevenZ.disabled())
}

#[cfg(feature = "cpio")]
fn cpio(bytes: &[u8], ctx: &mut Ctx<'_>) -> Result<Vec<Member>, ArchiveError> {
    extra::read_cpio(bytes, ctx)
}
#[cfg(not(feature = "cpio"))]
fn cpio(_bytes: &[u8], _ctx: &mut Ctx<'_>) -> Result<Vec<Member>, ArchiveError> {
    Err(Kind::Cpio.disabled())
}

#[cfg(feature = "iso")]
fn iso(bytes: &[u8], ctx: &mut Ctx<'_>) -> Result<Vec<Member>, ArchiveError> {
    extra::read_iso(bytes, ctx)
}
#[cfg(not(feature = "iso"))]
fn iso(_bytes: &[u8], _ctx: &mut Ctx<'_>) -> Result<Vec<Member>, ArchiveError> {
    Err(Kind::Iso.disabled())
}

#[cfg(feature = "xar")]
fn xar(bytes: &[u8], ctx: &mut Ctx<'_>) -> Result<Vec<Member>, ArchiveError> {
    extra::read_xar(bytes, ctx)
}
#[cfg(not(feature = "xar"))]
fn xar(_bytes: &[u8], _ctx: &mut Ctx<'_>) -> Result<Vec<Member>, ArchiveError> {
    Err(Kind::Xar.disabled())
}

#[cfg(feature = "udf")]
fn udf(bytes: &[u8], ctx: &mut Ctx<'_>) -> Result<Vec<Member>, ArchiveError> {
    extra::read_udf(bytes, ctx)
}
#[cfg(not(feature = "udf"))]
fn udf(_bytes: &[u8], _ctx: &mut Ctx<'_>) -> Result<Vec<Member>, ArchiveError> {
    Err(Kind::Udf.disabled())
}

#[cfg(feature = "rar")]
fn rar(bytes: &[u8], ctx: &mut Ctx<'_>) -> Result<Vec<Member>, ArchiveError> {
    extra::read_rar(bytes, ctx)
}
#[cfg(not(feature = "rar"))]
fn rar(_bytes: &[u8], _ctx: &mut Ctx<'_>) -> Result<Vec<Member>, ArchiveError> {
    Err(Kind::Rar.disabled())
}

#[cfg(feature = "zip")]
fn read_zip(bytes: &[u8], ctx: &mut Ctx<'_>) -> Result<Vec<Member>, ArchiveError> {
    use hivepack::zip::{Archive, ErrorCode, Flags, OpenFlags, em, stat};
    let archive = Archive::open(bytes, OpenFlags::RDONLY).map_err(corrupt)?;
    let count = archive.get_num_entries(Flags::NONE);
    if count > ctx.limits.max_files as u64 {
        return Err(ArchiveError::TooMany {
            limit: ctx.limits.max_files,
        });
    }
    let mut members = Vec::new();
    for index in 0..count {
        let info = archive.stat_index(index, Flags::NONE).map_err(corrupt)?;
        if info.valid & stat::ENCRYPTION_METHOD != 0 && info.encryption_method != em::NONE {
            return Err(ArchiveError::Corrupt("encrypted zip entry".into()));
        }
        let raw = archive.get_name(index, Flags::NONE).map_err(corrupt)?;
        if raw.ends_with(b"/") || raw.ends_with(b"\\") {
            continue;
        }
        let path = sanitize(&String::from_utf8_lossy(raw))?;
        let known = info.valid & stat::SIZE != 0;
        let declared = if known { info.size } else { 0 };
        if known {
            account(ctx, declared)?;
        }
        let mut file = archive.fopen_index(index, Flags::NONE).map_err(|err| {
            if matches!(err.code(), ErrorCode::NoPasswd | ErrorCode::WrongPasswd) {
                ArchiveError::Corrupt("encrypted zip entry".into())
            } else {
                corrupt(err)
            }
        })?;
        let bytes = if known {
            read_declared(&mut file, declared, ctx.limits)?
        } else {
            let bytes = read_until(&mut file, ctx.limits)?;
            account(ctx, bytes.len() as u64)?;
            bytes
        };
        members.push(Member { path, bytes });
    }
    Ok(members)
}

#[cfg(feature = "tar")]
fn read_tar(bytes: &[u8], ctx: &mut Ctx<'_>) -> Result<Vec<Member>, ArchiveError> {
    use hivepack::tar::{Reader, TYPE_REG, TYPE_REG_A};
    let mut archive = Reader::new(Cursor::new(bytes));
    let mut members = Vec::new();
    while let Some(header) = archive.next().map_err(corrupt)? {
        if header.typeflag != TYPE_REG && header.typeflag != TYPE_REG_A {
            continue;
        }
        let path = sanitize(&String::from_utf8_lossy(&header.name))?;
        let declared =
            u64::try_from(header.size).map_err(|_| corrupt("negative tar member size"))?;
        account(ctx, declared)?;
        let bytes = read_declared(&mut archive, declared, ctx.limits)?;
        members.push(Member { path, bytes });
        if members.len() > ctx.limits.max_files {
            return Err(ArchiveError::TooMany {
                limit: ctx.limits.max_files,
            });
        }
    }
    Ok(members)
}

#[cfg(feature = "sevenz")]
fn read_7z(bytes: &[u8], ctx: &mut Ctx<'_>) -> Result<Vec<Member>, ArchiveError> {
    use hivepack::sevenz::{Archive, Options};
    let options = Options {
        memory_limit: ctx.limits.max_decoder_memory,
        decoder_memory_limit: ctx.limits.max_decoder_memory,
        ..Options::default()
    };
    let mut archive = Archive::open_with(Cursor::new(bytes), &options)
        .map_err(|err| sevenz_error(err, ctx.limits))?;
    // hivepack sizes its LZMA window to the output, so a header can name a
    // huge dictionary and still decode a tiny file. Refuse that declaration
    // before any folder is decoded.
    for folder in 0..archive.folders() {
        let Some(coding) = archive.folder_coding(folder) else {
            continue;
        };
        let Some(dictionary) = coding.dictionary else {
            continue;
        };
        if u64::from(dictionary) > ctx.limits.max_decoder_memory {
            return Err(ArchiveError::TooLarge {
                what: "7z decoder memory",
                limit: ctx.limits.max_decoder_memory,
            });
        }
    }
    let mut files = archive.files();
    let mut members = Vec::new();
    while let Some(entry) = files.next().map_err(|err| sevenz_error(err, ctx.limits))? {
        if entry.encrypted {
            return Err(ArchiveError::Corrupt("encrypted 7z entry".into()));
        }
        if entry.is_dir || !entry.has_stream {
            continue;
        }
        let path = sanitize(&entry.name)?;
        account(ctx, entry.size)?;
        let bytes = read_declared(&mut files, entry.size, ctx.limits)?;
        members.push(Member { path, bytes });
        if members.len() > ctx.limits.max_files {
            return Err(ArchiveError::TooMany {
                limit: ctx.limits.max_files,
            });
        }
    }
    Ok(members)
}

/// The decoder's memory-limit error is a size limit, everything else is damage.
#[cfg(feature = "sevenz")]
fn sevenz_error(err: hivepack::sevenz::Error, limits: &Limits) -> ArchiveError {
    match err {
        hivepack::sevenz::Error::Mem => ArchiveError::TooLarge {
            what: "7z decoder memory",
            limit: limits.max_decoder_memory,
        },
        other => corrupt(other),
    }
}

pub(super) fn sanitize(name: &str) -> Result<String, ArchiveError> {
    if name.contains('\0') {
        return Err(ArchiveError::UnsafePath(
            "archive member path contains NUL".into(),
        ));
    }
    let mut out = String::new();
    for part in name.split(['/', '\\']) {
        if part.is_empty() || part == "." {
            continue;
        }
        if part == ".." {
            return Err(ArchiveError::UnsafePath(
                "archive member path escapes the archive".into(),
            ));
        }
        if out.is_empty() && has_drive_prefix(part) {
            return Err(ArchiveError::UnsafePath(
                "archive member path has a drive prefix".into(),
            ));
        }
        if !out.is_empty() {
            out.push('/');
        }
        out.push_str(part);
    }
    if out.is_empty() {
        return Err(ArchiveError::UnsafePath(
            "archive member path is empty".into(),
        ));
    }
    Ok(out)
}

/// `C:` and friends. Joined onto a base directory on Windows they would replace it.
fn has_drive_prefix(part: &str) -> bool {
    let bytes = part.as_bytes();
    bytes.len() >= 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':'
}

fn join_path(prefix: &str, name: &str) -> String {
    if prefix.is_empty() {
        name.to_string()
    } else {
        format!("{prefix}/{name}")
    }
}

#[cfg(any(
    feature = "zip",
    feature = "tar",
    feature = "sevenz",
    feature = "cpio",
    feature = "iso",
    feature = "xar",
    feature = "udf",
    feature = "rar",
))]
fn account(ctx: &mut Ctx<'_>, bytes: u64) -> Result<(), ArchiveError> {
    if bytes > ctx.limits.max_member {
        return Err(ArchiveError::TooLarge {
            what: "archive member",
            limit: ctx.limits.max_member,
        });
    }
    ctx.total = ctx.total.saturating_add(bytes);
    if ctx.total > ctx.limits.max_total {
        return Err(ArchiveError::TooLarge {
            what: "expanded archive",
            limit: ctx.limits.max_total,
        });
    }
    Ok(())
}

#[cfg(any(
    feature = "zip",
    feature = "tar",
    feature = "sevenz",
    feature = "cpio",
    feature = "iso",
    feature = "xar",
))]
fn read_declared(
    reader: &mut dyn Read,
    declared: u64,
    limits: &Limits,
) -> Result<Vec<u8>, ArchiveError> {
    if declared > limits.max_member {
        return Err(ArchiveError::TooLarge {
            what: "archive member",
            limit: limits.max_member,
        });
    }
    let mut buf = Vec::new();
    buf.try_reserve(usize::try_from(declared).unwrap_or(usize::MAX))
        .map_err(|_| ArchiveError::Corrupt("out of memory".into()))?;
    reader
        .take(declared)
        .read_to_end(&mut buf)
        .map_err(corrupt)?;
    if buf.len() as u64 != declared {
        return Err(ArchiveError::Corrupt("truncated archive member".into()));
    }
    Ok(buf)
}

/// Read a member whose uncompressed size was not in the header, still capped.
#[cfg(feature = "zip")]
fn read_until(reader: &mut dyn Read, limits: &Limits) -> Result<Vec<u8>, ArchiveError> {
    let mut buf = Vec::new();
    let mut piece = [0u8; 8192];
    loop {
        let n = reader.read(&mut piece).map_err(corrupt)?;
        if n == 0 {
            return Ok(buf);
        }
        if (buf.len() as u64).saturating_add(n as u64) > limits.max_member {
            return Err(ArchiveError::TooLarge {
                what: "archive member",
                limit: limits.max_member,
            });
        }
        buf.extend_from_slice(&piece[..n]);
    }
}

#[cfg(all(
    test,
    feature = "zip",
    feature = "tar",
    feature = "sevenz",
    feature = "tar-bz2",
    feature = "tar-zst"
))]
pub(super) struct Limited<R> {
    inner: R,
    left: u64,
}

#[cfg(all(
    test,
    feature = "zip",
    feature = "tar",
    feature = "sevenz",
    feature = "tar-bz2",
    feature = "tar-zst"
))]
impl<R> Limited<R> {
    pub(super) fn new(inner: R, limit: u64) -> Self {
        Self { inner, left: limit }
    }
}

#[cfg(all(
    test,
    feature = "zip",
    feature = "tar",
    feature = "sevenz",
    feature = "tar-bz2",
    feature = "tar-zst"
))]
impl<R: Read> Read for Limited<R> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if self.left == 0 {
            // A stream that ends exactly at the cap is fine; one more byte is not.
            let mut probe = [0u8; 1];
            return match self.inner.read(&mut probe)? {
                0 => Ok(0),
                _ => Err(io::Error::new(io::ErrorKind::InvalidData, EXPAND_CAP_MSG)),
            };
        }
        let max = usize::try_from(self.left)
            .unwrap_or(usize::MAX)
            .min(buf.len());
        let read = self.inner.read(&mut buf[..max])?;
        self.left -= read as u64;
        Ok(read)
    }
}

/// `true` when a prefix sniff already has `limit` bytes and should stop.
#[cfg(feature = "tar")]
fn take_capped(
    out: &mut Vec<u8>,
    chunk: &[u8],
    limit: u64,
    prefix: bool,
) -> Result<bool, ArchiveError> {
    if prefix {
        let room = usize::try_from(limit)
            .unwrap_or(usize::MAX)
            .saturating_sub(out.len());
        let n = room.min(chunk.len());
        out.extend_from_slice(&chunk[..n]);
        return Ok(out.len() as u64 >= limit);
    }
    if (out.len() as u64).saturating_add(chunk.len() as u64) > limit {
        return Err(ArchiveError::TooLarge {
            what: "expanded archive",
            limit,
        });
    }
    out.extend_from_slice(chunk);
    Ok(false)
}

#[cfg(feature = "tar")]
fn prefix_or(prefix: bool, err: ArchiveError) -> Result<Vec<u8>, ArchiveError> {
    if prefix { Ok(Vec::new()) } else { Err(err) }
}

/// Gzip via hivepack inflate, window bits 15+16. `prefix` keeps the first
/// `limit` bytes and swallows decoder errors.
#[cfg(feature = "tar")]
fn gunzip(bytes: &[u8], limit: u64, prefix: bool) -> Result<Vec<u8>, ArchiveError> {
    use hivepack::deflate::{Flush, InBuffer, Inflate, OutBuffer, Status};
    let mut inflate = match Inflate::new(31) {
        Ok(inflate) => inflate,
        Err(err) => return prefix_or(prefix, corrupt(err)),
    };
    let mut out = Vec::new();
    let mut input = InBuffer::new(bytes);
    let mut piece = [0u8; 8192];
    loop {
        let (written, status, before) = {
            let mut output = OutBuffer::new(&mut piece);
            let before = input.pos;
            let status = match inflate.inflate(&mut output, &mut input, Flush::NoFlush) {
                Ok(status) => status,
                Err(_) if prefix => return Ok(out),
                Err(err) => return Err(corrupt(err)),
            };
            (output.pos, status, before)
        };
        if take_capped(&mut out, &piece[..written], limit, prefix)? {
            return Ok(out);
        }
        if status == Status::StreamEnd {
            return Ok(out);
        }
        if written == 0 && input.pos == before {
            return if prefix {
                Ok(out)
            } else {
                Err(corrupt("truncated gzip stream"))
            };
        }
    }
}

/// xz via hivepack. A prefix sniff uses a small memory cap and ignores errors.
#[cfg(feature = "tar")]
fn unxz(bytes: &[u8], limit: u64, memlimit: u64, prefix: bool) -> Result<Vec<u8>, ArchiveError> {
    use hivepack::xz::{Action, InBuffer, OutBuffer, Status, Stream};
    let cap = memlimit.max(1);
    let mut stream = match Stream::stream_decoder(cap, 0) {
        Ok(stream) => stream,
        Err(err) => return prefix_or(prefix, xz_err(err, cap)),
    };
    let mut out = Vec::new();
    let mut input = InBuffer::new(bytes);
    let mut piece = [0u8; 8192];
    loop {
        let (written, status, before) = {
            let mut output = OutBuffer::new(&mut piece);
            let before = input.pos;
            let status = match stream.code(&mut output, &mut input, Action::Finish) {
                Ok(status) => status,
                Err(_) if prefix => return Ok(out),
                Err(err) => return Err(xz_err(err, cap)),
            };
            (output.pos, status, before)
        };
        if take_capped(&mut out, &piece[..written], limit, prefix)? {
            return Ok(out);
        }
        if status == Status::StreamEnd {
            return Ok(out);
        }
        if written == 0 && input.pos == before {
            return if prefix {
                Ok(out)
            } else {
                Err(corrupt("truncated xz stream"))
            };
        }
    }
}

#[cfg(feature = "tar")]
fn xz_err(err: hivepack::xz::Error, memlimit: u64) -> ArchiveError {
    match err {
        hivepack::xz::Error::Mem | hivepack::xz::Error::Memlimit => ArchiveError::TooLarge {
            what: "xz decoder memory",
            limit: memlimit,
        },
        other => corrupt(other),
    }
}

#[cfg(feature = "tar-bz2")]
fn unbz2(bytes: &[u8], limit: u64, prefix: bool) -> Result<Vec<u8>, ArchiveError> {
    use hivepack::bzip2::{Decompress, InBuffer, OutBuffer, Status};
    let mut dec = Decompress::new(false);
    let mut out = Vec::new();
    let mut input = InBuffer::new(bytes);
    let mut piece = [0u8; 8192];
    loop {
        let (written, status, before) = {
            let mut output = OutBuffer::new(&mut piece);
            let before = input.pos;
            let status = match dec.decompress(&mut output, &mut input) {
                Ok(status) => status,
                Err(_) if prefix => return Ok(out),
                Err(err) => return Err(corrupt(err)),
            };
            (output.pos, status, before)
        };
        if take_capped(&mut out, &piece[..written], limit, prefix)? {
            return Ok(out);
        }
        if status == Status::StreamEnd {
            return Ok(out);
        }
        if written == 0 && input.pos == before {
            return if prefix {
                Ok(out)
            } else {
                Err(corrupt("truncated bzip2 stream"))
            };
        }
    }
}

/// Sniffing passes a 16 MiB window. A full decode passes the largest power of
/// two that fits in [`Limits::max_decoder_memory`].
#[cfg(feature = "tar-zst")]
fn unzst(bytes: &[u8], limit: u64, window: usize, prefix: bool) -> Result<Vec<u8>, ArchiveError> {
    use hivepack::zstd::{DCtx, InBuffer, OutBuffer};
    let mut dctx = DCtx::new();
    if let Err(err) = dctx.set_max_window_size(window) {
        return prefix_or(prefix, corrupt(err));
    }
    let mut out = Vec::new();
    let mut input = InBuffer::new(bytes);
    let mut piece = [0u8; 8192];
    loop {
        let (written, hint, before) = {
            let mut output = OutBuffer::new(&mut piece);
            let before = input.pos;
            let hint = match dctx.decompress_stream(&mut output, &mut input) {
                Ok(hint) => hint,
                Err(_) if prefix => return Ok(out),
                Err(err) => return Err(corrupt(err)),
            };
            (output.pos, hint, before)
        };
        if take_capped(&mut out, &piece[..written], limit, prefix)? {
            return Ok(out);
        }
        if hint == 0 && input.pos == input.src.len() {
            return Ok(out);
        }
        if written == 0 && input.pos == before {
            return if prefix {
                Ok(out)
            } else {
                Err(corrupt("truncated zstd stream"))
            };
        }
    }
}

#[cfg(feature = "tar")]
/// First decoded block of a gzip stream. Decode errors are ignored, so a
/// truncated prefix of a large file still answers the question.
pub(super) fn gz_prefix(bytes: &[u8]) -> Vec<u8> {
    gunzip(bytes, TAR_BLOCK as u64, true).unwrap_or_default()
}

#[cfg(feature = "tar")]
/// First decoded block of an xz stream. See [`gz_prefix`].
pub(super) fn xz_prefix(bytes: &[u8]) -> Vec<u8> {
    // 64 MiB is enough for a normal dictionary and is not allocated unless the
    // stream asks for it. A larger request fails the sniff; the file name still
    // selects the format, and the full decode uses `max_decoder_memory`.
    unxz(bytes, TAR_BLOCK as u64, 64 * 1024 * 1024, true).unwrap_or_default()
}

#[cfg(feature = "tar-bz2")]
pub(super) fn bz2_prefix(bytes: &[u8]) -> Vec<u8> {
    unbz2(bytes, TAR_BLOCK as u64, true).unwrap_or_default()
}

/// Sniffing keeps the zstd window at 16 MiB, so a hostile header cannot make
/// detection allocate much. A stream that needs more is not detected by content;
/// its file name (`.tar.zst`) still selects it.
#[cfg(feature = "tar-zst")]
pub(super) fn zst_prefix(bytes: &[u8]) -> Vec<u8> {
    unzst(bytes, TAR_BLOCK as u64, 1 << 24, true).unwrap_or_default()
}
