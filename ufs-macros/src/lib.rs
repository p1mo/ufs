//! `bind_dir!` implementation. Tokens are parsed by hand and the generated Rust
//! is spliced back onto the caller's `$crate` ident. Archive bytes are expanded
//! with the `ufs-base` crate when `archives = true`.

#![forbid(unsafe_code)]
#![warn(missing_docs)]

use proc_macro::{Delimiter, Group, Ident, Literal, Punct, Spacing, Span, TokenStream, TokenTree};
use std::path::{Path, PathBuf};

use ufs_base::{archive, compress};

mod syntax;

/// Defaults for the embed limits; each can be changed with a numeric option.
const MAX_FILES: usize = 100_000;
const MAX_DEPTH: usize = 64;
const MAX_TOTAL: u64 = 256 * 1024 * 1024;

/// Compile-time limits for one `bind_dir!` call.
#[derive(Clone)]
struct Caps {
    /// Most files embedded, archive members included.
    max_files: usize,
    /// Most directory levels below the root.
    max_depth: usize,
    /// Most bytes embedded in total.
    max_total: u64,
    /// Largest single file or archive member.
    max_file_size: u64,
    /// Limits for expanding archives (`archives = true`).
    archive: archive::Limits,
}

impl Caps {
    fn new() -> Self {
        Self {
            max_files: MAX_FILES,
            max_depth: MAX_DEPTH,
            max_total: MAX_TOTAL,
            max_file_size: compress::MAX_UNCOMPRESSED as u64,
            archive: archive::Limits::default(),
        }
    }
}

struct Args {
    path: String,
    read: bool,
    root: bool,
    absolute: bool,
    /// `None` stores the file as-is. A level selects compression.
    compress: Option<compress::Level>,
    /// The call said `compress = false` (or `off` / `none`). Distinct from
    /// "not mentioned", because `algorithm = lz4` alone turns compression on.
    compress_off: bool,
    algorithm: Option<compress::Algorithm>,
    /// Skip files that already look compressed. Default on.
    skip_compressed: bool,
    archives: bool,
    archive_entry: bool,
    include: Vec<String>,
    exclude: Vec<String>,
    /// `true` keeps dot-files. `false` skips them. Default `true`.
    hidden: bool,
    follow_symlinks: bool,
    caps: Caps,
}

impl Args {
    fn builtin() -> Self {
        Self {
            path: String::new(),
            read: true,
            root: false,
            absolute: false,
            compress: None,
            compress_off: false,
            algorithm: None,
            skip_compressed: true,
            archives: false,
            archive_entry: true,
            include: Vec::new(),
            exclude: Vec::new(),
            hidden: true,
            follow_symlinks: false,
            caps: Caps::new(),
        }
    }
}

/// A failure from the macro, optionally pointing at one token.
struct Fail {
    message: String,
    span: Option<Span>,
}

impl From<String> for Fail {
    fn from(message: String) -> Self {
        Fail {
            message,
            span: None,
        }
    }
}

impl From<&str> for Fail {
    fn from(message: &str) -> Self {
        Fail {
            message: message.to_string(),
            span: None,
        }
    }
}

#[derive(Debug)]
struct Asset {
    absolute: PathBuf,
    relative: String,
    size: u64,
}

enum Payload {
    /// `include_bytes!` of the original file.
    Raw,
    /// Uncompressed bytes that are not a source file (an archive member).
    /// Emitted as a byte-string literal, not a cache file.
    Literal(Vec<u8>),
    /// ULZ1 bytes emitted as a byte-string literal.
    Compressed(Vec<u8>),
    /// Path and size only. The original file is tracked with `include_bytes!`
    /// but its bytes are not referenced, so a release build can drop them.
    Omitted,
}

struct Planned {
    relative: String,
    size: u64,
    absolute: PathBuf,
    payload: Payload,
    /// Extra file to `include_bytes!` so Cargo rebuilds when an archive changes
    /// even if only its members are embedded.
    extra_track: Option<PathBuf>,
}

/// Embed a directory. Prefer [`ufs::bind_dir`](https://docs.rs/ufs), which documents
/// every option: `read`, `root`, `absolute`, `compress` (`fast`, `balanced`, `max`),
/// `algorithm` (`ulz1`, `lz4`, `zstd`, `brotli`, `deflate`), `skip_compressed`,
/// `include`, `exclude`, `hidden`, `follow_symlinks`, `archives`, `archive_entry`,
/// and the numeric limits `max_files`, `max_depth`, `max_total`, `max_file_size`,
/// `archive_max_files`, `archive_max_member`, `archive_max_total`, `archive_depth`,
/// `archive_max_decoder_memory` (whole numbers, products such as `64 * 1024 * 1024`,
/// `KiB` / `MiB` / `GiB` suffixes, or a quoted size such as `"512MiB"`). All of them
/// are optional. `..` is a normal path.
#[proc_macro]
pub fn bind_dir_impl(input: TokenStream) -> TokenStream {
    match expand(input) {
        Ok(stream) => stream,
        Err(fail) => error_tokens(&fail),
    }
}

fn expand(input: TokenStream) -> Result<TokenStream, Fail> {
    let (krate, rest) = split_krate(input)?;
    let manifest =
        std::env::var("CARGO_MANIFEST_DIR").map_err(|_| "CARGO_MANIFEST_DIR is not set")?;
    let manifest = PathBuf::from(manifest);
    let base = load_defaults(&manifest, |key| std::env::var(key).ok())?;
    let args = args_from_tokens(&lex_proc(rest), Span::call_site(), base).map_err(|err| Fail {
        message: err.message,
        span: err.span,
    })?;
    finish_expand(krate, manifest, args)
}

fn finish_expand(krate: Ident, manifest: PathBuf, args: Args) -> Result<TokenStream, Fail> {
    if args.compress.is_some() && !args.read {
        return Err("compress requires read = true".into());
    }
    if args.archives && !args.read {
        return Err("archives = true requires read = true".into());
    }
    let root = resolve_root(&manifest, &args.path, args.absolute)?;
    if args.archives
        && !cfg!(any(
            feature = "archive-zip",
            feature = "archive-tar",
            feature = "archive-7z",
            feature = "archive-tar-bz2",
            feature = "archive-tar-zst",
            feature = "archive-cpio",
            feature = "archive-iso",
            feature = "archive-xar",
            feature = "archive-udf",
            feature = "archive-rar"
        ))
    {
        return Err(
            "archives = true needs at least one archive feature (`archive-zip`, `archive-tar`, \
             `archive-7z`, `archive-tar-bz2`, `archive-tar-zst`, `archive-cpio`, `archive-iso`, \
             `archive-xar`, `archive-udf` or `archive-rar`)"
                .into(),
        );
    }
    let caps = &args.caps;
    if args.compress.is_some() && caps.max_file_size > compress::MAX_UNCOMPRESSED as u64 {
        return Err(format!(
            "max_file_size cannot exceed {} bytes when compress is used",
            compress::MAX_UNCOMPRESSED
        )
        .into());
    }
    let filter =
        ufs_base::glob::Filter::new(&args.include, &args.exclude).map_err(|err| err.to_string())?;
    let walk = Walk {
        filter,
        hidden: args.hidden,
        follow_symlinks: args.follow_symlinks,
    };
    let assets = collect_with(&root, args.root, &target_dirs(&manifest), caps, &walk)?;
    if args.read {
        let total: u64 = assets.iter().map(|asset| asset.size).sum();
        if total > caps.max_total {
            return Err(format!(
                "embedded files exceed the {} byte limit (max_total)",
                caps.max_total
            )
            .into());
        }
        for asset in &assets {
            if asset.size > caps.max_file_size {
                return Err(format!(
                    "{} exceeds the {} byte limit (max_file_size, {} bytes)",
                    asset.relative, caps.max_file_size, asset.size
                )
                .into());
            }
        }
    }
    let compression = args.compress.map(|level| Compression {
        level,
        algorithm: args.algorithm.unwrap_or(compress::Algorithm::Ulz1),
        skip_compressed: args.skip_compressed,
    });
    let planned = plan(
        &assets,
        args.read,
        compression,
        args.archives,
        args.archive_entry,
        caps,
    )?;
    let (body, blobs) = render(&planned);
    Ok(splice_crate(&krate, &body, &blobs)?)
}

fn split_krate(input: TokenStream) -> Result<(Ident, TokenStream), Fail> {
    let trees: Vec<TokenTree> = input.into_iter().collect();
    let marker_ok = matches!(
        trees.get(0..4),
        Some(
            [
                TokenTree::Punct(at),
                TokenTree::Ident(crate_kw),
                TokenTree::Ident(dollar_crate),
                TokenTree::Punct(semi),
            ]
        ) if at.as_char() == '@'
            && crate_kw.to_string() == "crate"
            && dollar_crate.to_string() == "$crate"
            && semi.as_char() == ';'
    );
    if !marker_ok {
        return Err("bind_dir_impl must be invoked through the ufs::bind_dir! macro".into());
    }
    let TokenTree::Ident(krate) = trees[2].clone() else {
        return Err("missing crate marker".into());
    };
    let rest: TokenStream = trees.into_iter().skip(4).collect();
    Ok((krate, rest))
}

fn lex_proc(stream: TokenStream) -> Vec<syntax::Spanned<Span>> {
    stream.into_iter().map(lex_tree).collect()
}

fn lex_tree(tree: TokenTree) -> syntax::Spanned<Span> {
    match tree {
        TokenTree::Ident(id) => {
            let span = id.span();
            syntax::Spanned {
                tok: syntax::Tok::Ident(id.to_string()),
                span,
            }
        }
        TokenTree::Literal(lit) => {
            let span = lit.span();
            syntax::Spanned {
                tok: syntax::Tok::Literal(lit.to_string()),
                span,
            }
        }
        TokenTree::Punct(punct) => {
            let span = punct.span();
            syntax::Spanned {
                tok: syntax::Tok::Punct(punct.as_char()),
                span,
            }
        }
        TokenTree::Group(group) => {
            let span = group.span();
            let open = match group.delimiter() {
                Delimiter::Parenthesis => '(',
                Delimiter::Bracket => '[',
                Delimiter::Brace => '{',
                Delimiter::None => '\0',
            };
            let inner = group.stream().into_iter().map(lex_tree).collect();
            syntax::Spanned {
                tok: syntax::Tok::Group(open, inner),
                span,
            }
        }
    }
}

/// Parse a call the way the unit tests write it: source text, no spans.
#[cfg(test)]
fn parse_args(input: &str) -> Result<Args, String> {
    let tokens = syntax::lex_text(input);
    args_from_tokens(&tokens, (), Args::builtin()).map_err(|err| err.message)
}

fn args_from_tokens<S: Copy>(
    tokens: &[syntax::Spanned<S>],
    fallback: S,
    mut args: Args,
) -> Result<Args, syntax::SyntaxError<S>> {
    let parsed = syntax::split_args(tokens, fallback)?;
    if parsed.path.is_empty() {
        return Err(syntax::SyntaxError {
            message: "directory path is empty".into(),
            span: Some(parsed.path_span),
        });
    }
    args.path = parsed.path;
    let mut seen = Vec::new();
    for option in parsed.options {
        let err = |message: String| syntax::SyntaxError {
            message,
            span: Some(option.key_span),
        };
        if !is_known_option(&option.key) {
            return Err(err(format!("unknown option `{}`", option.key)));
        }
        if seen.contains(&option.key) {
            return Err(err(format!("duplicate option `{}`", option.key)));
        }
        seen.push(option.key.clone());
        apply_option(&mut args, &option).map_err(|message| syntax::SyntaxError {
            message,
            span: option.value.first().map(|token| token.span),
        })?;
    }
    finalize_args(&mut args).map_err(|message| syntax::SyntaxError {
        message,
        span: None,
    })?;
    Ok(args)
}

fn apply_option<S: Copy>(args: &mut Args, option: &syntax::RawOption<S>) -> Result<(), String> {
    let key = option.key.as_str();
    if key == "include" || key == "exclude" {
        let items = syntax::string_list(&option.value).map_err(|err| err.message)?;
        let texts: Vec<String> = items.into_iter().map(|(text, _)| text).collect();
        if key == "include" {
            args.include = texts;
        } else {
            args.exclude = texts;
        }
        return Ok(());
    }
    let (value, _quoted) = syntax::value_text(&option.value).map_err(|err| err.message)?;
    apply_scalar(args, key, &value)
}

const FLAG_OPTIONS: [&str; 8] = [
    "read",
    "root",
    "absolute",
    "archives",
    "archive_entry",
    "skip_compressed",
    "hidden",
    "follow_symlinks",
];

fn is_known_option(key: &str) -> bool {
    key == "compress"
        || key == "algorithm"
        || key == "include"
        || key == "exclude"
        || FLAG_OPTIONS.contains(&key)
        || is_numeric_option(key)
}

fn parse_flag(key: &str, value: &str) -> Result<bool, String> {
    match value {
        "true" => Ok(true),
        "false" => Ok(false),
        _ => Err(format!("expected true or false after {key}, found {value}")),
    }
}

const NUMERIC_OPTIONS: [&str; 9] = [
    "max_files",
    "max_depth",
    "max_total",
    "max_file_size",
    "archive_max_files",
    "archive_max_member",
    "archive_max_total",
    "archive_depth",
    "archive_max_decoder_memory",
];

fn is_numeric_option(key: &str) -> bool {
    NUMERIC_OPTIONS.contains(&key)
}

/// One tebibyte. Byte limits above this are rejected: they cannot be embedded
/// and they overflow comfortable `u64` products of user input.
const BYTE_CEILING: u64 = 1 << 40;

/// A whole number, or a product of whole numbers (`64 * 1024 * 1024`). `_`
/// separators are allowed, as in Rust literals, and each factor may carry a binary
/// size suffix: `KiB`, `MiB` or `GiB` (`64MiB`).
fn parse_number(key: &str, value: &str) -> Result<u64, String> {
    let mut total: u64 = 1;
    let mut factors = 0u32;
    for factor in value.split('*') {
        factors += 1;
        let factor: String = factor
            .chars()
            .filter(|ch| !ch.is_whitespace() && *ch != '_')
            .collect();
        let digits_end = factor
            .find(|ch: char| !ch.is_ascii_digit())
            .unwrap_or(factor.len());
        let (digits, suffix) = factor.split_at(digits_end);
        let unit: u64 = match suffix {
            "" => 1,
            "KiB" => 1 << 10,
            "MiB" => 1 << 20,
            "GiB" => 1 << 30,
            _ => {
                return Err(format!(
                    "expected a whole number after {key}, found {value} (units: KiB, MiB, GiB)"
                ));
            }
        };
        if digits.is_empty() {
            return Err(format!(
                "expected a whole number after {key}, found {value}"
            ));
        }
        let number = digits
            .parse::<u64>()
            .map_err(|_| format!("{key} is too large: {value}"))?;
        total = number
            .checked_mul(unit)
            .and_then(|n| total.checked_mul(n))
            .ok_or_else(|| format!("{key} is too large: {value}"))?;
    }
    if factors == 0 {
        return Err(format!(
            "expected a whole number after {key}, found {value}"
        ));
    }
    Ok(total)
}

/// The words `archive_depth` accepts besides a number.
fn nesting_word(value: &str) -> Option<archive::Nesting> {
    match value {
        "none" | "off" => Some(archive::Nesting::Off),
        "unlimited" => Some(archive::Nesting::Unlimited),
        _ => None,
    }
}

/// Apply a numeric option given as text: a number, a product, a size with a unit, or for
/// `archive_depth` also `none`, `off` or `unlimited`. Quoted forms (`"512MiB"`) are
/// accepted; `value_text` has already removed the quotes.
fn apply_numeric_text(caps: &mut Caps, key: &str, value: &str) -> Result<(), String> {
    if key == "archive_depth"
        && let Some(nesting) = nesting_word(value)
    {
        caps.archive.nesting = nesting;
        return Ok(());
    }
    let number = parse_number(key, value)?;
    apply_numeric(caps, key, number)
}

fn apply_numeric(caps: &mut Caps, key: &str, number: u64) -> Result<(), String> {
    let as_usize = |n: u64| usize::try_from(n).map_err(|_| format!("{key} is too large"));
    let bytes = |n: u64| -> Result<u64, String> {
        if n == 0 {
            return Err(format!("{key} must be greater than zero"));
        }
        if n > BYTE_CEILING {
            return Err(format!("{key} exceeds the 1 TiB ceiling"));
        }
        Ok(n)
    };
    let count = |n: u64, allow_zero: bool| -> Result<usize, String> {
        if n == 0 && !allow_zero {
            return Err(format!("{key} must be greater than zero"));
        }
        if n > u64::from(u32::MAX) {
            return Err(format!("{key} exceeds {0}", u32::MAX));
        }
        as_usize(n)
    };
    match key {
        "max_files" => caps.max_files = count(number, false)?,
        "max_depth" => caps.max_depth = count(number, true)?,
        "max_total" => caps.max_total = bytes(number)?,
        "max_file_size" => {
            let number = bytes(number)?;
            caps.max_file_size = number;
            caps.archive.max_compressed = number;
        }
        "archive_max_files" => caps.archive.max_files = count(number, false)?,
        "archive_max_member" => caps.archive.max_member = bytes(number)?,
        "archive_max_total" => caps.archive.max_total = bytes(number)?,
        "archive_max_decoder_memory" => caps.archive.max_decoder_memory = bytes(number)?,
        "archive_depth" => {
            let levels = count(number, true)?;
            caps.archive.nesting = archive::Nesting::from(Some(levels));
        }
        _ => unreachable!("checked by is_numeric_option"),
    }
    Ok(())
}

fn validate_caps(caps: &Caps) -> Result<(), String> {
    if caps.max_files == 0 || caps.archive.max_files == 0 {
        return Err("a file limit must be greater than zero".into());
    }
    for (name, value) in [
        ("max_total", caps.max_total),
        ("max_file_size", caps.max_file_size),
        ("archive_max_member", caps.archive.max_member),
        ("archive_max_total", caps.archive.max_total),
        (
            "archive_max_decoder_memory",
            caps.archive.max_decoder_memory,
        ),
        ("max_compressed", caps.archive.max_compressed),
    ] {
        if value == 0 {
            return Err(format!("{name} must be greater than zero"));
        }
        if value > BYTE_CEILING {
            return Err(format!("{name} exceeds the 1 TiB ceiling"));
        }
    }
    Ok(())
}

fn parse_compress(value: &str) -> Result<Option<compress::Level>, String> {
    match value {
        "false" | "off" | "none" => Ok(None),
        "true" | "balanced" | "default" => Ok(Some(compress::Level::Balanced)),
        "fast" | "min" => Ok(Some(compress::Level::Fast)),
        "max" | "best" | "high" => Ok(Some(compress::Level::Max)),
        other => Err(format!(
            "unknown compress level `{other}` (expected false, fast, balanced, or max)"
        )),
    }
}

fn apply_scalar(args: &mut Args, key: &str, value: &str) -> Result<(), String> {
    if is_numeric_option(key) {
        apply_numeric_text(&mut args.caps, key, value)?;
        return Ok(());
    }
    if key == "compress" {
        match parse_compress(value)? {
            Some(level) => {
                args.compress = Some(level);
                args.compress_off = false;
            }
            None => {
                args.compress = None;
                args.compress_off = true;
            }
        }
        return Ok(());
    }
    if key == "algorithm" {
        let algorithm = compress::Algorithm::from_name(value).ok_or_else(|| {
            format!(
                "unknown compression algorithm `{value}` (expected ulz1, lz4, zstd, brotli, or deflate)"
            )
        })?;
        args.algorithm = Some(algorithm);
        return Ok(());
    }
    let flag = parse_flag(key, value)?;
    match key {
        "read" => args.read = flag,
        "root" => args.root = flag,
        "absolute" => args.absolute = flag,
        "archives" => args.archives = flag,
        "archive_entry" => args.archive_entry = flag,
        "skip_compressed" => args.skip_compressed = flag,
        "hidden" => args.hidden = flag,
        "follow_symlinks" => args.follow_symlinks = flag,
        _ => unreachable!("checked by is_known_option"),
    }
    Ok(())
}

/// `algorithm` alone means `compress = balanced`. A missing codec feature is an
/// error that names the feature. Zero and over-ceiling limits are rejected.
fn finalize_args(args: &mut Args) -> Result<(), String> {
    if args.algorithm.is_some() && args.compress_off {
        return Err("algorithm cannot be combined with compress = false".into());
    }
    if args.algorithm.is_some() && args.compress.is_none() {
        args.compress = Some(compress::Level::Balanced);
    }
    if args.compress.is_some() {
        let algorithm = args.algorithm.unwrap_or(compress::Algorithm::Ulz1);
        if !algorithm.is_enabled() {
            return Err(format!(
                "compression algorithm `{}` is not compiled in; enable the `{}` feature",
                algorithm.name(),
                algorithm.feature()
            ));
        }
    }
    validate_caps(&args.caps)
}

/// How `collect` decides which files to embed.
struct Walk {
    filter: ufs_base::glob::Filter,
    /// `true` keeps names that start with `.`.
    hidden: bool,
    follow_symlinks: bool,
}

impl Default for Walk {
    fn default() -> Self {
        Self {
            filter: ufs_base::glob::Filter::default(),
            hidden: true,
            follow_symlinks: false,
        }
    }
}

/// What `plan` compresses with. One struct, so `plan` stays under clippy's argument cap.
struct Compression {
    level: compress::Level,
    algorithm: compress::Algorithm,
    skip_compressed: bool,
}

const OPTION_NAMES: [&str; 21] = [
    "read",
    "root",
    "absolute",
    "archives",
    "archive_entry",
    "skip_compressed",
    "hidden",
    "follow_symlinks",
    "compress",
    "algorithm",
    "include",
    "exclude",
    "max_files",
    "max_depth",
    "max_total",
    "max_file_size",
    "archive_max_files",
    "archive_max_member",
    "archive_max_total",
    "archive_depth",
    "archive_max_decoder_memory",
];

/// Builtin defaults, then `[workspace.metadata.ufs]`, then `[package.metadata.ufs]`,
/// then `UFS_<OPTION>`. Call-site options are applied by the caller on top.
fn load_defaults(
    manifest_dir: &Path,
    lookup: impl Fn(&str) -> Option<String>,
) -> Result<Args, String> {
    let mut args = Args::builtin();
    let manifest_dir = canonical_if_exists(manifest_dir);
    if let Some(root) = workspace_root(&manifest_dir) {
        apply_table(
            &mut args,
            &root.join("Cargo.toml"),
            "workspace.metadata.ufs",
        )?;
    }
    apply_table(
        &mut args,
        &manifest_dir.join("Cargo.toml"),
        "package.metadata.ufs",
    )?;
    for key in OPTION_NAMES {
        let env = format!("UFS_{}", key.to_ascii_uppercase());
        if let Some(value) = lookup(&env) {
            apply_config(&mut args, key, &value)?;
        }
    }
    Ok(args)
}

fn apply_table(args: &mut Args, path: &Path, table: &str) -> Result<(), String> {
    let Ok(text) = std::fs::read_to_string(path) else {
        return Ok(());
    };
    for (key, value) in metadata_entries(&text, table) {
        apply_config(args, &key, &value).map_err(|err| format!("{}: {err}", path.display()))?;
    }
    Ok(())
}

fn apply_config(args: &mut Args, key: &str, raw: &str) -> Result<(), String> {
    if !is_known_option(key) {
        return Err(format!("unknown option `{key}`"));
    }
    if key == "include" || key == "exclude" {
        let items = parse_config_list(raw)?;
        if key == "include" {
            args.include = items;
        } else {
            args.exclude = items;
        }
        return Ok(());
    }
    apply_scalar(args, key, &unquote_config(raw)?)
}

/// Entries of one `[table]` in a Cargo.toml. Strings, numbers, bools and
/// one-line arrays. Comments after `#` are ignored outside quotes.
fn metadata_entries(toml: &str, table: &str) -> Vec<(String, String)> {
    let header = format!("[{table}]");
    let mut active = false;
    let mut out = Vec::new();
    for line in toml.lines() {
        let trimmed = strip_toml_comment(line).trim();
        if trimmed.is_empty() {
            continue;
        }
        if trimmed.starts_with('[') && trimmed.ends_with(']') {
            active = trimmed == header;
            continue;
        }
        if !active {
            continue;
        }
        let Some((key, value)) = trimmed.split_once('=') else {
            continue;
        };
        let key = key.trim();
        if key.is_empty() || key.contains(char::is_whitespace) {
            continue;
        }
        out.push((key.to_string(), value.trim().to_string()));
    }
    out
}

fn strip_toml_comment(line: &str) -> &str {
    let mut in_string = false;
    let mut escape = false;
    let mut quote = '\0';
    for (index, ch) in line.char_indices() {
        if in_string {
            if escape {
                escape = false;
                continue;
            }
            if ch == '\\' && quote == '"' {
                escape = true;
                continue;
            }
            if ch == quote {
                in_string = false;
            }
            continue;
        }
        if ch == '"' || ch == '\'' {
            in_string = true;
            quote = ch;
            continue;
        }
        if ch == '#' {
            return &line[..index];
        }
    }
    line
}

fn unquote_config(raw: &str) -> Result<String, String> {
    let raw = raw.trim();
    if raw.starts_with('"') || raw.starts_with('r') {
        return syntax::unquote(raw);
    }
    if raw.len() >= 2 && raw.starts_with('\'') && raw.ends_with('\'') {
        return Ok(raw[1..raw.len() - 1].to_string());
    }
    if raw.is_empty() {
        return Err("missing value".into());
    }
    Ok(raw.to_string())
}

fn parse_config_list(raw: &str) -> Result<Vec<String>, String> {
    let raw = raw.trim();
    let Some(inner) = raw
        .strip_prefix('[')
        .and_then(|text| text.strip_suffix(']'))
    else {
        return Ok(vec![unquote_config(raw)?]);
    };
    if inner.trim().is_empty() {
        return Ok(Vec::new());
    }
    inner
        .split(',')
        .map(|part| unquote_config(part.trim()))
        .collect()
}

fn resolve_root(manifest: &Path, requested: &str, absolute: bool) -> Result<PathBuf, String> {
    if requested.contains('\0') {
        return Err("directory path contains a NUL byte".into());
    }
    let requested_path = Path::new(requested);
    let joined = if absolute {
        if !requested_path.is_absolute() {
            return Err("absolute = true requires an absolute path".into());
        }
        requested_path.to_path_buf()
    } else {
        manifest.join(requested_path)
    };
    let meta = std::fs::symlink_metadata(&joined)
        .map_err(|err| format!("cannot read {}: {err}", joined.display()))?;
    if meta.file_type().is_symlink() {
        return Err(format!(
            "refusing to embed symlink directory {}",
            joined.display()
        ));
    }
    if !meta.is_dir() {
        return Err(format!("{} is not a directory", joined.display()));
    }
    let root = joined
        .canonicalize()
        .map_err(|err| format!("cannot resolve {}: {err}", joined.display()))?;
    if root.parent().is_none() {
        return Err("refusing to embed the filesystem root".into());
    }
    let manifest_canon = manifest
        .canonicalize()
        .map_err(|err| format!("cannot resolve manifest dir: {err}"))?;
    if !absolute && root == manifest_canon {
        return Err(
            "refusing to embed the crate root; choose a subdirectory, or pass absolute = true"
                .into(),
        );
    }
    if target_dirs(manifest)
        .iter()
        .any(|target| root.starts_with(canonical_if_exists(target)))
    {
        return Err("refusing to embed the Cargo target directory".into());
    }
    Ok(root)
}

#[cfg(test)]
fn collect(
    root: &Path,
    with_root: bool,
    targets: &[PathBuf],
    caps: &Caps,
) -> Result<Vec<Asset>, String> {
    collect_with(root, with_root, targets, caps, &Walk::default())
}

struct Frame {
    dir: PathBuf,
    /// Canonical directories from the embed root down to `dir`.
    chain: Vec<PathBuf>,
    depth: usize,
    /// Stored relative directory, `/`-separated, already including `root = true`.
    prefix: String,
    /// `false` after a symlink was followed out of the embed root.
    inside: bool,
}

fn collect_with(
    root: &Path,
    with_root: bool,
    targets: &[PathBuf],
    caps: &Caps,
    walk: &Walk,
) -> Result<Vec<Asset>, String> {
    let targets: Vec<PathBuf> = targets.iter().map(|dir| canonical_if_exists(dir)).collect();
    let in_target = |path: &Path| targets.iter().any(|dir| path.starts_with(dir));
    let mut files = Vec::new();
    let mut stack = vec![Frame {
        dir: root.to_path_buf(),
        chain: vec![canonical_if_exists(root)],
        depth: 0,
        prefix: root_label(root, with_root)?,
        inside: true,
    }];
    while let Some(frame) = stack.pop() {
        if frame.depth > caps.max_depth {
            return Err(format!(
                "directory nests deeper than {} levels (max_depth)",
                caps.max_depth
            ));
        }
        let reader = std::fs::read_dir(&frame.dir)
            .map_err(|err| format!("cannot read {}: {err}", frame.dir.display()))?;
        for entry in reader {
            let entry =
                entry.map_err(|err| format!("cannot read {}: {err}", frame.dir.display()))?;
            let name = entry.file_name();
            let name = name
                .to_str()
                .ok_or_else(|| format!("{} is not utf-8", entry.path().display()))?;
            if name.is_empty() || name == "." || name == ".." {
                return Err(format!("refusing path component `{name}`"));
            }
            if !walk.hidden && name.starts_with('.') {
                continue;
            }
            let path = entry.path();
            let file_type = entry
                .file_type()
                .map_err(|err| format!("cannot stat {}: {err}", path.display()))?;
            let relative = join_rel(&frame.prefix, name);
            if file_type.is_symlink() {
                if !walk.follow_symlinks {
                    continue;
                }
                let resolved = path
                    .canonicalize()
                    .map_err(|err| format!("cannot resolve {}: {err}", path.display()))?;
                if in_target(&resolved) {
                    continue;
                }
                if frame.chain.iter().any(|seen| seen == &resolved) {
                    return Err(format!("refusing symlink cycle {}", path.display()));
                }
                let meta = std::fs::symlink_metadata(&resolved)
                    .map_err(|err| format!("cannot stat {}: {err}", resolved.display()))?;
                if meta.is_dir() {
                    let mut chain = frame.chain.clone();
                    chain.push(resolved.clone());
                    stack.push(Frame {
                        dir: resolved.clone(),
                        chain,
                        depth: frame.depth + 1,
                        prefix: relative,
                        inside: resolved.starts_with(root),
                    });
                    continue;
                }
                if !meta.is_file() {
                    continue;
                }
                if !walk.filter.allows(&relative) {
                    continue;
                }
                push_file(&mut files, caps, resolved, relative, meta.len())?;
                continue;
            }
            if in_target(&path) {
                continue;
            }
            if frame.inside && !path.starts_with(root) {
                return Err(format!("{} is outside {}", path.display(), root.display()));
            }
            if file_type.is_dir() {
                let canon = canonical_if_exists(&path);
                let mut chain = frame.chain.clone();
                if !chain.iter().any(|seen| seen == &canon) {
                    chain.push(canon);
                }
                stack.push(Frame {
                    dir: path,
                    chain,
                    depth: frame.depth + 1,
                    prefix: relative,
                    inside: frame.inside,
                });
                continue;
            }
            if !file_type.is_file() {
                continue;
            }
            if !walk.filter.allows(&relative) {
                continue;
            }
            let meta = entry
                .metadata()
                .map_err(|err| format!("cannot stat {}: {err}", path.display()))?;
            push_file(&mut files, caps, path, relative, meta.len())?;
        }
    }
    files.sort_by(|a, b| path_order(&a.relative, &b.relative));
    Ok(files)
}

fn root_label(root: &Path, with_root: bool) -> Result<String, String> {
    if !with_root {
        return Ok(String::new());
    }
    let name = root
        .file_name()
        .ok_or("embed root has no file name")?
        .to_str()
        .ok_or("embed root name is not utf-8")?;
    if name.is_empty() || name == "." || name == ".." {
        return Err("embed root has an unusable name".into());
    }
    Ok(name.to_string())
}

fn join_rel(prefix: &str, name: &str) -> String {
    if prefix.is_empty() {
        name.to_string()
    } else {
        format!("{prefix}/{name}")
    }
}

fn push_file(
    files: &mut Vec<Asset>,
    caps: &Caps,
    path: PathBuf,
    relative: String,
    size: u64,
) -> Result<(), String> {
    if files.len() >= caps.max_files {
        return Err(format!(
            "directory has more than {} files (max_files)",
            caps.max_files
        ));
    }
    files.push(Asset {
        absolute: path,
        relative,
        size,
    });
    Ok(())
}

fn plan(
    assets: &[Asset],
    read: bool,
    compression: Option<Compression>,
    archives: bool,
    archive_entry: bool,
    caps: &Caps,
) -> Result<Vec<Planned>, String> {
    let mut planned = Vec::with_capacity(assets.len());
    let mut pending = Vec::new();
    let mut total = 0u64;
    for asset in assets {
        if !read {
            planned.push(Planned {
                relative: asset.relative.clone(),
                size: asset.size,
                absolute: asset.absolute.clone(),
                payload: Payload::Omitted,
                extra_track: None,
            });
            continue;
        }
        let bytes = read_regular(&asset.absolute, caps.max_file_size)?;
        let looks_archive =
            archive::is_archive_name(&asset.relative) || archive::is_archive_bytes(&bytes);
        if archives && looks_archive {
            let nodes = archive::expand_with(&bytes, &asset.relative, archive_entry, &caps.archive)
                .map_err(|err| format!("{}: {err}", asset.relative))?;
            if archive_entry {
                queue(
                    &mut pending,
                    &mut total,
                    &asset.relative,
                    bytes,
                    Some(asset.absolute.clone()),
                    None,
                    caps,
                )?;
            }
            for node in nodes {
                let relative = format!("{}/{}", asset.relative, node.path);
                let track = if archive_entry {
                    None
                } else {
                    Some(asset.absolute.clone())
                };
                queue(
                    &mut pending,
                    &mut total,
                    &relative,
                    node.bytes,
                    None,
                    track,
                    caps,
                )?;
            }
            continue;
        }
        queue(
            &mut pending,
            &mut total,
            &asset.relative,
            bytes,
            Some(asset.absolute.clone()),
            None,
            caps,
        )?;
    }
    planned.extend(finish(compression.as_ref(), pending)?);
    // Archive members were queued next to their archive, nested archives after
    // their children. One final sort gives `UFS::get` a sorted collection.
    planned.sort_by(|a, b| path_order(&a.relative, &b.relative));
    Ok(planned)
}

/// Order of `std::path::Path`: component by component, so `a/x` sorts before
/// `a-b/x` even though `-` is less than `/` as text. Generated entries use this
/// order so the runtime can binary-search them.
fn path_order(a: &str, b: &str) -> std::cmp::Ordering {
    a.split('/').cmp(b.split('/'))
}

struct Pending {
    relative: String,
    bytes: Vec<u8>,
    original: Option<PathBuf>,
    extra_track: Option<PathBuf>,
}

fn queue(
    pending: &mut Vec<Pending>,
    total: &mut u64,
    relative: &str,
    bytes: Vec<u8>,
    original: Option<PathBuf>,
    extra_track: Option<PathBuf>,
    caps: &Caps,
) -> Result<(), String> {
    if bytes.len() as u64 > caps.max_file_size {
        return Err(format!(
            "{relative} exceeds the {} byte limit (max_file_size, {} bytes)",
            caps.max_file_size,
            bytes.len()
        ));
    }
    *total = total.saturating_add(bytes.len() as u64);
    if *total > caps.max_total {
        return Err(format!(
            "embedded files exceed the {} byte limit (max_total)",
            caps.max_total
        ));
    }
    if pending.len() >= caps.max_files {
        return Err(format!(
            "more than {} files would be embedded (max_files)",
            caps.max_files
        ));
    }
    pending.push(Pending {
        relative: relative.to_string(),
        bytes,
        original,
        extra_track,
    });
    Ok(())
}

fn finish(
    compression: Option<&Compression>,
    pending: Vec<Pending>,
) -> Result<Vec<Planned>, String> {
    let mut blobs = if let Some(compression) = compression {
        let inputs: Vec<&[u8]> = pending.iter().map(|item| item.bytes.as_slice()).collect();
        compress::compress_many_with(&inputs, compression.algorithm, compression.level)
            .map_err(str::to_string)?
    } else {
        Vec::new()
    };
    let mut planned = Vec::with_capacity(pending.len());
    for (index, item) in pending.into_iter().enumerate() {
        let use_compressed = compression.is_some_and(|compression| {
            let skip = compression.skip_compressed
                && compress::looks_incompressible(&item.relative, &item.bytes);
            !skip && blobs[index].len() < item.bytes.len()
        });
        if use_compressed {
            planned.push(Planned {
                relative: item.relative,
                size: item.bytes.len() as u64,
                absolute: item.original.unwrap_or_default(),
                payload: Payload::Compressed(std::mem::take(&mut blobs[index])),
                extra_track: item.extra_track,
            });
            continue;
        }
        if let Some(path) = item.original {
            planned.push(Planned {
                relative: item.relative,
                size: item.bytes.len() as u64,
                absolute: path,
                payload: Payload::Raw,
                extra_track: item.extra_track,
            });
        } else {
            planned.push(Planned {
                relative: item.relative,
                size: item.bytes.len() as u64,
                absolute: PathBuf::new(),
                payload: Payload::Literal(item.bytes),
                extra_track: item.extra_track,
            });
        }
    }
    Ok(planned)
}

fn read_regular(path: &Path, max_file_size: u64) -> Result<Vec<u8>, String> {
    let meta = std::fs::symlink_metadata(path)
        .map_err(|err| format!("cannot stat {}: {err}", path.display()))?;
    if !meta.file_type().is_file() {
        return Err(format!("{} is not a regular file", path.display()));
    }
    if meta.len() > max_file_size {
        return Err(format!(
            "{} exceeds the {max_file_size} byte limit (max_file_size, {} bytes)",
            path.display(),
            meta.len()
        ));
    }
    std::fs::read(path).map_err(|err| format!("cannot read {}: {err}", path.display()))
}

/// Every directory that may hold Cargo build output for this crate: the one named
/// by `CARGO_TARGET_DIR` / `CARGO_BUILD_TARGET_DIR`, `<crate>/target`, and
/// `<workspace root>/target` when the crate is a workspace member.
fn target_dirs(manifest: &Path) -> Vec<PathBuf> {
    let env_dir =
        std::env::var_os("CARGO_TARGET_DIR").or_else(|| std::env::var_os("CARGO_BUILD_TARGET_DIR"));
    let cwd = std::env::current_dir().unwrap_or_default();
    target_dirs_from(manifest, env_dir, &cwd)
}

/// Pure part of [`target_dirs`]. A relative `env_dir` is relative to `cwd`, the
/// directory cargo runs `rustc` in.
fn target_dirs_from(
    manifest: &Path,
    env_dir: Option<std::ffi::OsString>,
    cwd: &Path,
) -> Vec<PathBuf> {
    let mut dirs: Vec<PathBuf> = Vec::new();
    if let Some(dir) = env_dir {
        let dir = PathBuf::from(dir);
        dirs.push(if dir.is_absolute() {
            dir
        } else {
            cwd.join(dir)
        });
    }
    let manifest = canonical_if_exists(manifest);
    dirs.push(manifest.join("target"));
    if let Some(root) = workspace_root(&manifest) {
        dirs.push(root.join("target"));
    }
    dirs.dedup();
    dirs
}

/// The nearest ancestor directory whose `Cargo.toml` has a `[workspace]` table.
fn workspace_root(manifest: &Path) -> Option<PathBuf> {
    manifest.ancestors().skip(1).find_map(|dir| {
        let text = std::fs::read_to_string(dir.join("Cargo.toml")).ok()?;
        has_workspace_table(&text).then(|| dir.to_path_buf())
    })
}

fn has_workspace_table(toml: &str) -> bool {
    toml.lines().any(|line| {
        let line = line.trim();
        line == "[workspace]" || line.starts_with("[workspace.")
    })
}

fn canonical_if_exists(path: &Path) -> PathBuf {
    path.canonicalize().unwrap_or_else(|_| path.to_path_buf())
}

/// Source text for the expansion plus the byte payloads it refers to.
///
/// Payloads are not written into the text. Each one is a placeholder identifier
/// (`__UFS_BYTES_<n>__`) that `splice_crate` swaps for a `Literal::byte_string`
/// after parsing, so a 64 MiB file is never turned into a 256 MiB source string.
fn render(planned: &[Planned]) -> (String, Vec<&[u8]>) {
    let mut body = String::from("{\n");
    let mut seen: Vec<&Path> = Vec::new();
    for (index, asset) in planned.iter().enumerate() {
        let track = match &asset.payload {
            Payload::Raw => None,
            Payload::Omitted => Some(asset.absolute.as_path()),
            Payload::Literal(_) | Payload::Compressed(_) => asset
                .extra_track
                .as_deref()
                .or(Some(asset.absolute.as_path())),
        };
        let Some(path) = track else {
            continue;
        };
        if path.as_os_str().is_empty() || seen.contains(&path) {
            continue;
        }
        seen.push(path);
        let lit = rust_string(&path_lit(path));
        body.push_str(&format!(
            "#[allow(dead_code)]\nconst _UFS_TRACK_{index}: &[u8] = include_bytes!({lit});\n"
        ));
    }
    // Identical literal and compressed payloads share one static, so two
    // archive members with the same bytes are one allocation in the binary.
    let mut blobs: Vec<&[u8]> = Vec::new();
    let mut ids = Vec::with_capacity(planned.len());
    for asset in planned {
        let bytes = match &asset.payload {
            Payload::Literal(bytes) | Payload::Compressed(bytes) => Some(bytes.as_slice()),
            Payload::Raw | Payload::Omitted => None,
        };
        ids.push(bytes.map(|bytes| {
            if let Some(index) = blobs.iter().position(|have| *have == bytes) {
                return index;
            }
            blobs.push(bytes);
            blobs.len() - 1
        }));
    }
    for index in 0..blobs.len() {
        body.push_str(&format!(
            "static __UFS_BLOB_{index}: &[u8] = __UFS_BYTES_{index}__;\n"
        ));
    }
    body.push_str("__UFS_CRATE__::UFS::from_entries(vec![\n");
    for (asset, id) in planned.iter().zip(ids) {
        let rel = rust_string(&asset.relative);
        match &asset.payload {
            Payload::Raw => {
                let lit = rust_string(&path_lit(&asset.absolute));
                body.push_str(&format!(
                    "__UFS_CRATE__::Entry::embedded({rel}, include_bytes!({lit})),\n"
                ));
            }
            Payload::Literal(_) => {
                body.push_str(&format!(
                    "__UFS_CRATE__::Entry::embedded({rel}, __UFS_BLOB_{}),\n",
                    id.expect("literal has a blob")
                ));
            }
            Payload::Compressed(_) => {
                body.push_str(&format!(
                    "__UFS_CRATE__::Entry::compressed({rel}, {}u64, __UFS_BLOB_{}),\n",
                    asset.size,
                    id.expect("compressed payload has a blob")
                ));
            }
            Payload::Omitted => {
                body.push_str(&format!(
                    "__UFS_CRATE__::Entry::omitted({rel}, {}u64),\n",
                    asset.size
                ));
            }
        }
    }
    body.push_str("])\n}");
    (body, blobs)
}

const BLOB_PREFIX: &str = "__UFS_BYTES_";

#[cfg(test)]
fn blob_placeholder<'a>(blobs: &mut Vec<&'a [u8]>, bytes: &'a [u8]) -> String {
    blobs.push(bytes);
    format!("{BLOB_PREFIX}{}__", blobs.len() - 1)
}

/// Index from a placeholder identifier, `None` for any other identifier.
fn blob_index(ident: &str) -> Option<usize> {
    ident
        .strip_prefix(BLOB_PREFIX)?
        .strip_suffix("__")?
        .parse()
        .ok()
}

fn path_lit(path: &Path) -> String {
    path.to_string_lossy().replace('\\', "/")
}

fn rust_string(value: &str) -> String {
    let mut out = String::from("\"");
    for ch in value.chars() {
        match ch {
            '\\' => out.push_str("\\\\"),
            '"' => out.push_str("\\\""),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if c.is_control() => out.push_str(&format!("\\u{{{:x}}}", c as u32)),
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

fn splice_crate(krate: &Ident, body: &str, blobs: &[&[u8]]) -> Result<TokenStream, String> {
    let parsed: TokenStream = body
        .parse()
        .map_err(|_| "internal codegen error: generated code did not parse".to_string())?;
    Ok(replace_crate(krate, blobs, parsed))
}

fn replace_crate(krate: &Ident, blobs: &[&[u8]], input: TokenStream) -> TokenStream {
    input
        .into_iter()
        .map(|tree| match tree {
            TokenTree::Ident(id) if id.to_string() == "__UFS_CRATE__" => {
                TokenTree::Ident(krate.clone())
            }
            TokenTree::Ident(id) => match blob_index(&id.to_string()).and_then(|i| blobs.get(i)) {
                Some(bytes) => TokenTree::Literal(Literal::byte_string(bytes)),
                None => TokenTree::Ident(id),
            },
            TokenTree::Group(group) => {
                let inner = replace_crate(krate, blobs, group.stream());
                TokenTree::Group(Group::new(group.delimiter(), inner))
            }
            other => other,
        })
        .collect()
}

fn error_tokens(fail: &Fail) -> TokenStream {
    let span = fail.span.unwrap_or_else(Span::call_site);
    let mut literal = Literal::string(&fail.message);
    literal.set_span(span);
    let mut group = Group::new(
        Delimiter::Parenthesis,
        TokenStream::from(TokenTree::Literal(literal)),
    );
    group.set_span(span);
    let punct = |ch: char, spacing: Spacing| {
        let mut punct = Punct::new(ch, spacing);
        punct.set_span(span);
        TokenTree::Punct(punct)
    };
    let ident = |name: &str| TokenTree::Ident(Ident::new(name, span));
    TokenStream::from_iter([
        punct(':', Spacing::Joint),
        punct(':', Spacing::Alone),
        ident("core"),
        punct(':', Spacing::Joint),
        punct(':', Spacing::Alone),
        ident("compile_error"),
        punct('!', Spacing::Alone),
        TokenTree::Group(group),
    ])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_options() {
        let args = parse_args(r#""examples/files""#).unwrap();
        assert_eq!(args.path, "examples/files");
        assert!(args.read);
        assert!(args.compress.is_none());

        #[cfg(feature = "compression-ulz1")]
        {
            let args =
                parse_args(r#""assets", compress = true, root = true, read = false,"#).unwrap();
            assert_eq!(args.compress, Some(compress::Level::Balanced));
            assert!(args.root && !args.read);

            let args = parse_args(r#""assets", compress = fast"#).unwrap();
            assert_eq!(args.compress, Some(compress::Level::Fast));
            assert!(parse_args(r#""assets", compress = "max", compress = max"#).is_err());
            let args = parse_args(r#""assets", compress = "best""#).unwrap();
            assert_eq!(args.compress, Some(compress::Level::Max));
        }
        let args = parse_args(r#""assets", compress = false"#).unwrap();
        assert!(args.compress.is_none());
        assert!(parse_args(r#""a", compress = nope"#).is_err());

        let args = parse_args(r#"r"examples/files""#).unwrap();
        assert_eq!(args.path, "examples/files");

        let args = parse_args(r##"r#"examples/files"#"##).unwrap();
        assert_eq!(args.path, "examples/files");

        assert!(parse_args(r#""a", nope = true"#).is_err());
        assert!(parse_args(r#""a", read = false, read = true"#).is_err());
        assert!(parse_args("").is_err());
    }

    #[test]
    fn unescapes_paths() {
        assert_eq!(syntax::unquote(r#""a\\b\"c""#).unwrap(), "a\\b\"c");
    }

    #[test]
    fn skips_symlinks_and_rejects_escape() {
        let root = std::env::temp_dir().join(format!("ufs-macro-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let manifest = root.join("crate");
        let assets = manifest.join("assets");
        let outside = root.join("outside");
        std::fs::create_dir_all(&assets).unwrap();
        std::fs::create_dir_all(&outside).unwrap();
        std::fs::write(assets.join("keep.txt"), b"keep").unwrap();
        std::fs::write(outside.join("secret.txt"), b"secret").unwrap();
        #[cfg(unix)]
        std::os::unix::fs::symlink(outside.join("secret.txt"), assets.join("leak.txt")).unwrap();

        let resolved = resolve_root(&manifest, "assets", false).unwrap();
        let found = collect(&resolved, false, &[manifest.join("target")], &Caps::new()).unwrap();
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].relative, "keep.txt");

        let escaped = resolve_root(&manifest, "../outside", false).unwrap();
        assert_eq!(escaped, outside.canonicalize().unwrap());
        let shown = collect(&escaped, true, &[manifest.join("target")], &Caps::new()).unwrap();
        assert_eq!(shown[0].relative, "outside/secret.txt");
        assert_eq!(
            collect(&escaped, false, &[manifest.join("target")], &Caps::new()).unwrap()[0].relative,
            "secret.txt"
        );

        let with_root = collect(&resolved, true, &[manifest.join("target")], &Caps::new()).unwrap();
        assert_eq!(with_root[0].relative, "assets/keep.txt");

        let abs = resolved.to_str().unwrap();
        let via_absolute = resolve_root(&manifest, abs, true).unwrap();
        assert_eq!(via_absolute, resolved);
        assert!(resolve_root(&manifest, "assets", true).is_err());

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn generated_order_matches_path_order() {
        let mut names = ["a-b/x", "a/x", "a", "a/y/z", "b", "a.txt"];
        names.sort_by(|a, b| path_order(a, b));
        let mut expected = names.map(PathBuf::from);
        expected.sort();
        assert_eq!(names.map(PathBuf::from), expected);
        assert_eq!(names[0], "a");
        assert!(names.iter().position(|n| *n == "a/x") < names.iter().position(|n| *n == "a-b/x"));
    }

    #[test]
    fn numeric_options_are_parsed_with_underscores() {
        let args = parse_args(
            r#""assets", max_files = 1_000, max_depth = 3, max_total = 4096, max_file_size = 100, archive_max_files = 7, archive_max_member = 8, archive_max_total = 9, archive_depth = 2, archive_max_decoder_memory = 10"#,
        )
        .unwrap();
        assert_eq!(args.caps.max_files, 1000);
        assert_eq!(args.caps.max_depth, 3);
        assert_eq!(args.caps.max_total, 4096);
        assert_eq!(args.caps.max_file_size, 100);
        assert_eq!(args.caps.archive.max_compressed, 100);
        assert_eq!(args.caps.archive.max_files, 7);
        assert_eq!(args.caps.archive.max_member, 8);
        assert_eq!(args.caps.archive.max_total, 9);
        assert_eq!(args.caps.archive.nesting, archive::Nesting::Depth(2));
        assert_eq!(args.caps.archive.max_decoder_memory, 10);
    }

    #[test]
    fn defaults_match_the_documented_limits() {
        let args = parse_args(r#""assets""#).unwrap();
        assert_eq!(args.caps.max_files, 100_000);
        assert_eq!(args.caps.max_depth, 64);
        assert_eq!(args.caps.max_total, 256 * 1024 * 1024);
        assert_eq!(args.caps.max_file_size, 64 * 1024 * 1024);
        assert_eq!(args.caps.archive, archive::Limits::default());
    }

    #[test]
    fn bad_numeric_options_are_rejected() {
        assert!(
            parse_args(r#""a", max_files = 1, max_files = 2"#)
                .err()
                .unwrap()
                .contains("duplicate")
        );
        assert!(parse_args(r#""a", max_files = lots"#).is_err());
        assert!(parse_args(r#""a", max_files = true"#).is_err());
        assert_eq!(
            parse_args(r#""a", max_files = "5""#)
                .unwrap()
                .caps
                .max_files,
            5
        );
        assert!(parse_args(r#""a", max_files = 0"#).is_err());
        assert!(parse_args(r#""a", max_total = 0"#).is_err());
        assert_eq!(
            parse_args(r#""a", max_depth = 0"#).unwrap().caps.max_depth,
            0
        );
        assert!(parse_args(r#""a", max_files = 99999999999999999999999"#).is_err());
        assert!(parse_args(r#""a", archive_depth = 99999999999"#).is_err());
        assert!(parse_args(r#""a", max_depth = -1"#).is_err());
    }

    #[test]
    fn collect_enforces_max_files_and_max_depth_at_the_boundary() {
        let dir = std::env::temp_dir().join(format!("ufs-macro-caps-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("a/b")).unwrap();
        for file in ["x", "a/y", "a/b/z"] {
            std::fs::write(dir.join(file), b"1").unwrap();
        }
        let target = dir.join("target");
        let mut caps = Caps::new();
        caps.max_files = 3;
        caps.max_depth = 2;
        assert_eq!(
            collect(&dir, false, std::slice::from_ref(&target), &caps)
                .unwrap()
                .len(),
            3
        );
        caps.max_files = 2;
        assert!(
            collect(&dir, false, std::slice::from_ref(&target), &caps)
                .unwrap_err()
                .contains("max_files")
        );
        caps.max_files = 3;
        caps.max_depth = 1;
        assert!(
            collect(&dir, false, std::slice::from_ref(&target), &caps)
                .unwrap_err()
                .contains("max_depth")
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn queue_enforces_size_total_and_file_limits() {
        let mut caps = Caps::new();
        caps.max_file_size = 4;
        caps.max_total = 6;
        caps.max_files = 2;
        let mut pending = Vec::new();
        let mut total = 0;
        queue(&mut pending, &mut total, "a", vec![0; 4], None, None, &caps).unwrap();
        let err = queue(
            &mut pending,
            &mut total,
            "big",
            vec![0; 5],
            None,
            None,
            &caps,
        )
        .unwrap_err();
        assert!(err.contains("max_file_size"), "{err}");
        let err = queue(&mut pending, &mut total, "b", vec![0; 3], None, None, &caps).unwrap_err();
        assert!(err.contains("max_total"), "{err}");
        let mut total = 0;
        let mut pending = Vec::new();
        queue(&mut pending, &mut total, "a", vec![0; 1], None, None, &caps).unwrap();
        queue(&mut pending, &mut total, "b", vec![0; 1], None, None, &caps).unwrap();
        let err = queue(&mut pending, &mut total, "c", vec![0; 1], None, None, &caps).unwrap_err();
        assert!(err.contains("max_files"), "{err}");
    }

    #[test]
    fn workspace_table_is_recognised() {
        assert!(has_workspace_table(
            "[package]\nname = \"a\"\n\n[workspace]\nmembers = []\n"
        ));
        assert!(has_workspace_table("[workspace.dependencies]\nx = \"1\""));
        assert!(!has_workspace_table("[package]\nname = \"workspace\"\n"));
        assert!(!has_workspace_table("# [workspace]\n"));
    }

    #[test]
    fn target_dirs_cover_crate_workspace_and_env() {
        let base = std::env::temp_dir().join(format!("ufs-macro-ws-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        let member = base.join("crates/app");
        std::fs::create_dir_all(&member).unwrap();
        std::fs::write(
            base.join("Cargo.toml"),
            "[workspace]\nmembers = [\"crates/app\"]\n",
        )
        .unwrap();
        std::fs::write(member.join("Cargo.toml"), "[package]\nname = \"app\"\n").unwrap();
        let canon = base.canonicalize().unwrap();

        let dirs = target_dirs_from(&member, None, Path::new("/cwd"));
        assert!(dirs.contains(&canon.join("crates/app/target")), "{dirs:?}");
        assert!(dirs.contains(&canon.join("target")), "{dirs:?}");

        let dirs = target_dirs_from(&member, Some("out/build".into()), Path::new("/cwd"));
        assert_eq!(dirs[0], Path::new("/cwd/out/build"));
        let abs = if cfg!(windows) { "C:\\abs" } else { "/abs/t" };
        let dirs = target_dirs_from(&member, Some(abs.into()), Path::new("/cwd"));
        assert_eq!(dirs[0], Path::new(abs));

        // A standalone crate has no workspace target.
        let alone = std::env::temp_dir().join(format!("ufs-macro-alone-{}", std::process::id()));
        std::fs::create_dir_all(&alone).unwrap();
        std::fs::write(alone.join("Cargo.toml"), "[package]\nname = \"x\"\n").unwrap();
        let canon_alone = alone.canonicalize().unwrap();
        let dirs = target_dirs_from(&alone, None, Path::new("/cwd"));
        assert_eq!(dirs[0], canon_alone.join("target"));
        let _ = std::fs::remove_dir_all(&base);
        let _ = std::fs::remove_dir_all(&alone);
    }

    fn planned(relative: &str, payload: Payload, size: u64) -> Planned {
        Planned {
            relative: relative.into(),
            size,
            absolute: PathBuf::from("/abs").join(relative),
            payload,
            extra_track: None,
        }
    }

    #[test]
    fn render_keeps_payloads_out_of_the_source_text() {
        let big = vec![0xFFu8; 1 << 20];
        let planned = [
            planned("a.bin", Payload::Literal(big.clone()), big.len() as u64),
            planned("b.z", Payload::Compressed(vec![1, 2, 3]), 99),
            planned("c.txt", Payload::Raw, 5),
            planned("d.txt", Payload::Omitted, 7),
        ];
        let (body, blobs) = render(&planned);
        assert!(body.len() < 2048, "source text is {} bytes", body.len());
        assert_eq!(blobs.len(), 2);
        assert_eq!(blobs[0].len(), 1 << 20);
        assert_eq!(blobs[1], [1, 2, 3]);
        assert!(body.contains("__UFS_BYTES_0__") && body.contains("__UFS_BYTES_1__"));
        assert!(body.contains("static __UFS_BLOB_0:"));
        assert!(body.contains("Entry::compressed(\"b.z\", 99u64, __UFS_BLOB_1)"));
        assert!(body.contains("include_bytes!(\"/abs/c.txt\")"));
        assert!(body.contains("Entry::omitted(\"d.txt\", 7u64)"));
    }

    #[test]
    fn placeholder_indices_round_trip_and_ignore_other_names() {
        let mut blobs = Vec::new();
        let data = [9u8];
        assert_eq!(blob_placeholder(&mut blobs, &data), "__UFS_BYTES_0__");
        assert_eq!(blob_placeholder(&mut blobs, &data), "__UFS_BYTES_1__");
        assert_eq!(blob_index("__UFS_BYTES_12__"), Some(12));
        assert_eq!(blob_index("__UFS_BYTES_x__"), None);
        assert_eq!(blob_index("__UFS_BYTES_1"), None);
        assert_eq!(blob_index("my_ident"), None);
        assert_eq!(blob_index("__UFS_CRATE__"), None);
    }

    #[test]
    fn every_option_name_is_known_and_duplicates_are_caught() {
        for key in FLAG_OPTIONS {
            let ok = format!(r#""a", {key} = true"#);
            assert!(parse_args(&ok).is_ok(), "{key}");
            let twice = format!(r#""a", {key} = true, {key} = false"#);
            assert!(
                parse_args(&twice).err().unwrap().contains("duplicate"),
                "{key}"
            );
            let bad = format!(r#""a", {key} = maybe"#);
            assert!(
                parse_args(&bad).err().unwrap().contains("true or false"),
                "{key}"
            );
        }
        assert!(
            parse_args(r#""a", compress = fast, compress = max"#)
                .err()
                .unwrap()
                .contains("duplicate")
        );
        for key in NUMERIC_OPTIONS {
            let twice = format!(r#""a", {key} = 1, {key} = 2"#);
            assert!(
                parse_args(&twice).err().unwrap().contains("duplicate"),
                "{key}"
            );
        }
        assert!(
            parse_args(r#""a", colour = true"#)
                .err()
                .unwrap()
                .contains("unknown option")
        );
        assert!(
            parse_args(r#""a", colour = 5"#)
                .err()
                .unwrap()
                .contains("unknown option")
        );
    }

    #[test]
    fn numbers_accept_products_and_size_units() {
        assert_eq!(parse_number("k", "1_000").unwrap(), 1000);
        assert_eq!(
            parse_number("k", "64 * 1024 * 1024").unwrap(),
            64 * 1024 * 1024
        );
        assert_eq!(parse_number("k", "64MiB").unwrap(), 64 << 20);
        assert_eq!(parse_number("k", "512KiB").unwrap(), 512 << 10);
        assert_eq!(parse_number("k", "2GiB").unwrap(), 2 << 30);
        assert_eq!(parse_number("k", "4 * 16MiB").unwrap(), 64 << 20);
        assert!(parse_number("k", "u64::MAX").is_err());
        for bad in [
            "", "*", "2 *", "* 2", "5 KB", "5mib", "MiB", "1.5", "-1", "1 + 1", "0x10",
        ] {
            assert!(parse_number("k", bad).is_err(), "{bad:?}");
        }
        // overflow is an error, not a wrap
        assert!(parse_number("k", "18446744073709551615 * 2").is_err());
        assert!(parse_number("k", "17179869184GiB").is_err());
        assert!(parse_number("k", "99999999999999999999").is_err());
    }

    #[test]
    fn options_with_expressions_parse_end_to_end() {
        let args = parse_args(
            r#""a", max_total = 256 * 1024 * 1024, max_file_size = 16MiB, max_files = 2_000, read = true"#,
        )
        .unwrap();
        assert_eq!(args.caps.max_total, 256 << 20);
        assert_eq!(args.caps.max_file_size, 16 << 20);
        assert_eq!(args.caps.max_files, 2000);
        assert!(args.read);
        assert_eq!(
            parse_args(r#""a", max_total = "5MiB""#)
                .unwrap()
                .caps
                .max_total,
            5 << 20
        );
    }

    #[test]
    fn archive_depth_follows_the_nesting_table() {
        let depth = |text: &str| {
            parse_args(&format!(r#""a", archive_depth = {text}"#))
                .unwrap()
                .caps
                .archive
                .nesting
        };
        assert_eq!(depth("none"), archive::Nesting::Off);
        assert_eq!(depth("off"), archive::Nesting::Off);
        assert_eq!(depth("unlimited"), archive::Nesting::Unlimited);
        assert_eq!(depth("0"), archive::Nesting::Unlimited);
        assert_eq!(depth("3"), archive::Nesting::Depth(3));
        assert_eq!(
            parse_args(r#""a""#).unwrap().caps.archive.nesting,
            archive::Nesting::Depth(8)
        );
        assert!(parse_args(r#""a", archive_depth = sometimes"#).is_err());
        assert!(parse_args(r#""a", archive_depth = 99999999999"#).is_err());
        assert!(parse_args(r#""a", max_files = unlimited"#).is_err());
    }

    #[test]
    fn algorithm_alone_selects_balanced_and_rejects_off() {
        #[cfg(feature = "compression-zstd")]
        {
            let args = parse_args(r#""a", algorithm = "zstd""#).unwrap();
            assert_eq!(args.algorithm, Some(compress::Algorithm::Zstd));
            assert_eq!(args.compress, Some(compress::Level::Balanced));
        }
        #[cfg(feature = "compression-lz4")]
        {
            assert!(
                parse_args(r#""a", algorithm = lz4, compress = false"#)
                    .err()
                    .unwrap()
                    .contains("compress = false")
            );
        }
        assert!(parse_args(r#""a", algorithm = nope"#).is_err());
        assert!(parse_args(r#""a", include = ["**/*.png", "a.txt"], exclude = "x.tmp""#).is_ok());
        let hidden = parse_args(r#""a", hidden = false, follow_symlinks = true"#).unwrap();
        assert!(!hidden.hidden && hidden.follow_symlinks);
    }

    #[test]
    fn identical_payloads_share_one_static() {
        let bytes = vec![7u8, 7, 7];
        let planned = [
            planned("a.bin", Payload::Literal(bytes.clone()), 3),
            planned("b.bin", Payload::Literal(bytes), 3),
        ];
        let (body, blobs) = render(&planned);
        assert_eq!(blobs.len(), 1);
        assert_eq!(body.matches("__UFS_BLOB_0").count(), 3);
    }

    #[test]
    fn metadata_and_env_apply_in_order() {
        let dir = std::env::temp_dir().join(format!("ufs-meta-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let member = dir.join("app");
        std::fs::create_dir_all(&member).unwrap();
        std::fs::write(
            dir.join("Cargo.toml"),
            "[workspace]\nmembers = [\"app\"]\n\n[workspace.metadata.ufs]\nmax_files = 10\nhidden = false\n",
        )
        .unwrap();
        std::fs::write(
            member.join("Cargo.toml"),
            "[package]\nname = \"app\"\n\n[package.metadata.ufs]\nmax_files = 4\ninclude = [\"**/*.txt\"]\n",
        )
        .unwrap();
        let args = load_defaults(&member, |_| None).unwrap();
        assert_eq!(args.caps.max_files, 4);
        assert!(!args.hidden);
        assert_eq!(args.include, ["**/*.txt"]);
        let args =
            load_defaults(&member, |key| (key == "UFS_MAX_FILES").then(|| "9".into())).unwrap();
        assert_eq!(args.caps.max_files, 9);
        let call =
            args_from_tokens(&syntax::lex_text(r#""assets", max_files = 2"#), (), args).unwrap();
        assert_eq!(call.caps.max_files, 2);
        assert_eq!(call.path, "assets");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn filters_and_hidden_files_and_followed_symlinks() {
        let root = std::env::temp_dir().join(format!("ufs-filter-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(root.join("keep")).unwrap();
        std::fs::write(root.join("keep/a.txt"), b"a").unwrap();
        std::fs::write(root.join("keep/b.tmp"), b"b").unwrap();
        std::fs::write(root.join(".secret"), b"no").unwrap();
        let caps = Caps::new();
        let filter = ufs_base::glob::Filter::new(["**/*.txt"], ["**/b.tmp"]).unwrap();
        let walk = Walk {
            filter,
            hidden: false,
            follow_symlinks: false,
        };
        let found = collect_with(&root, false, &[root.join("target")], &caps, &walk).unwrap();
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].relative, "keep/a.txt");

        #[cfg(unix)]
        {
            let outside = root.join("outside");
            std::fs::create_dir_all(&outside).unwrap();
            std::fs::write(outside.join("gone.txt"), b"gone").unwrap();
            std::os::unix::fs::symlink(&outside, root.join("linkdir")).unwrap();
            std::os::unix::fs::symlink(outside.join("gone.txt"), root.join("link.txt")).unwrap();
            let walk = Walk {
                filter: ufs_base::glob::Filter::default(),
                hidden: true,
                follow_symlinks: true,
            };
            let found = collect_with(&root, false, &[root.join("target")], &caps, &walk).unwrap();
            let rels: Vec<_> = found.iter().map(|a| a.relative.as_str()).collect();
            assert!(rels.contains(&"link.txt"), "{rels:?}");
            assert!(rels.contains(&"linkdir/gone.txt"), "{rels:?}");
            let link = found.iter().find(|a| a.relative == "link.txt").unwrap();
            assert_eq!(
                link.absolute,
                outside.join("gone.txt").canonicalize().unwrap()
            );
        }
        let _ = std::fs::remove_dir_all(&root);
    }
}
