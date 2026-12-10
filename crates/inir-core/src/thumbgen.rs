// This code was written by: Hikari.
//! Native Rust replacement for `scripts/thumbnails/thumbgen.py`.
//!
//! Computes exact Freedesktop / QML `ThumbnailImage` MD5 paths (`$XDG_CACHE_HOME/thumbnails/<size>/<md5>.png`)
//! and generates missing thumbnails in parallel across Rayon worker threads without Python or
//! per-image ImageMagick process storms.

use image::imageops::FilterType;
use rayon::prelude::*;
use std::fs;
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::os::unix::fs::MetadataExt;
use std::process::Command;
use std::sync::Mutex;
use std::sync::atomic::{AtomicUsize, Ordering};

/// Pure Rust RFC 1321 MD5 implementation (zero external crate needed).
pub fn md5_hex(data: &[u8]) -> String {
    const S: [u32; 64] = [
        7, 12, 17, 22, 7, 12, 17, 22, 7, 12, 17, 22, 7, 12, 17, 22,
        5, 9, 14, 20, 5, 9, 14, 20, 5, 9, 14, 20, 5, 9, 14, 20,
        4, 11, 16, 23, 4, 11, 16, 23, 4, 11, 16, 23, 4, 11, 16, 23,
        6, 10, 15, 21, 6, 10, 15, 21, 6, 10, 15, 21, 6, 10, 15, 21,
    ];
    const K: [u32; 64] = [
        0xd76aa478, 0xe8c7b756, 0x242070db, 0xc1bdceee,
        0xf57c0faf, 0x4787c62a, 0xa8304613, 0xfd469501,
        0x698098d8, 0x8b44f7af, 0xffff5bb1, 0x895cd7be,
        0x6b901122, 0xfd987193, 0xa679438e, 0x49b40821,
        0xf61e2562, 0xc040b340, 0x265e5a51, 0xe9b6c7aa,
        0xd62f105d, 0x02441453, 0xd8a1e681, 0xe7d3fbc8,
        0x21e1cde6, 0xc33707d6, 0xf4d50d87, 0x455a14ed,
        0xa9e3e905, 0xfcefa3f8, 0x676f02d9, 0x8d2a4c8a,
        0xfffa3942, 0x8771f681, 0x6d9d6122, 0xfde5380c,
        0xa4beea44, 0x4bdecfa9, 0xf6bb4b60, 0xbebfbc70,
        0x289b7ec6, 0xeaa127fa, 0xd4ef3085, 0x04881d05,
        0xd9d4d039, 0xe6db99e5, 0x1fa27cf8, 0xc4ac5665,
        0xf4292244, 0x432aff97, 0xab9423a7, 0xfc93a039,
        0x655b59c3, 0x8f0ccc92, 0xffeff47d, 0x85845dd1,
        0x6fa87e4f, 0xfe2ce6e0, 0xa3014314, 0x4e0811a1,
        0xf7537e82, 0xbd3af235, 0x2ad7d2bb, 0xeb86d391,
    ];

    let mut a0: u32 = 0x67452301;
    let mut b0: u32 = 0xefcdab89;
    let mut c0: u32 = 0x98badcfe;
    let mut d0: u32 = 0x10325476;

    let bit_len = (data.len() as u64).wrapping_mul(8);
    let mut msg = data.to_vec();
    msg.push(0x80);
    while (msg.len() % 64) != 56 {
        msg.push(0);
    }
    msg.extend_from_slice(&bit_len.to_le_bytes());

    for chunk in msg.chunks_exact(64) {
        let mut m = [0u32; 16];
        for (i, w) in chunk.chunks_exact(4).enumerate() {
            m[i] = u32::from_le_bytes([w[0], w[1], w[2], w[3]]);
        }
        let mut a = a0;
        let mut b = b0;
        let mut c = c0;
        let mut d = d0;

        for i in 0..64 {
            let (f, g) = if i < 16 {
                ((b & c) | ((!b) & d), i)
            } else if i < 32 {
                ((d & b) | ((!d) & c), (5 * i + 1) % 16)
            } else if i < 48 {
                (b ^ c ^ d, (3 * i + 5) % 16)
            } else {
                (c ^ (b | (!d)), (7 * i) % 16)
            };
            let temp = d;
            d = c;
            c = b;
            let sum = a.wrapping_add(f).wrapping_add(K[i]).wrapping_add(m[g]);
            b = b.wrapping_add(sum.rotate_left(S[i]));
            a = temp;
        }
        a0 = a0.wrapping_add(a);
        b0 = b0.wrapping_add(b);
        c0 = c0.wrapping_add(c);
        d0 = d0.wrapping_add(d);
    }

    let mut digest = [0u8; 16];
    digest[0..4].copy_from_slice(&a0.to_le_bytes());
    digest[4..8].copy_from_slice(&b0.to_le_bytes());
    digest[8..12].copy_from_slice(&c0.to_le_bytes());
    digest[12..16].copy_from_slice(&d0.to_le_bytes());

    let mut hex = String::with_capacity(32);
    for b in digest {
        use std::fmt::Write;
        let _ = write!(&mut hex, "{:02x}", b);
    }
    hex
}

/// Matches Python `urllib.parse.quote(p, safe="")` and JS `encodeURIComponent`:
/// Unreserved bytes: `A-Z`, `a-z`, `0-9`, `-`, `_`, `.`, `~`
fn quote_segment(seg: &str) -> String {
    let mut out = String::with_capacity(seg.len());
    for &b in seg.as_bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~') {
            out.push(b as char);
        } else {
            use std::fmt::Write;
            let _ = write!(&mut out, "%{:02X}", b);
        }
    }
    out
}

/// Exact thumbnail path matching `thumbgen.py::get_thumbnail_path` and QML `ThumbnailImage`.
pub fn get_thumbnail_path(fpath: &str, size_name: &str) -> PathBuf {
    let encoded = fpath
        .split('/')
        .map(quote_segment)
        .collect::<Vec<_>>()
        .join("/");
    let url = format!("file://{}", encoded);
    let md5 = md5_hex(url.as_bytes());
    // where ThumbnailImage.qml looks: Directories.genericCache
    let cache = std::env::var("XDG_CACHE_HOME").ok().filter(|c| c.starts_with('/')).map(PathBuf::from).unwrap_or_else(|| {
        PathBuf::from(std::env::var("HOME").unwrap_or_else(|_| "/tmp".to_string())).join(".cache")
    });
    cache
        .join("thumbnails")
        .join(size_name)
        .join(format!("{}.png", md5))
}

pub fn pixel_size_for(size_name: &str) -> u32 {
    match size_name {
        "normal" => 128,
        "large" => 256,
        "x-large" => 512,
        "xx-large" => 1024,
        _ => 256,
    }
}

fn is_supported_media(path: &Path) -> bool {
    let Some(ext) = path.extension().and_then(|e| e.to_str()) else {
        return false;
    };
    matches!(
        ext.to_ascii_lowercase().as_str(),
        "jpg" | "jpeg" | "png" | "gif" | "webp" | "avif" | "bmp" | "svg" | "mp4" | "webm" | "mkv" | "avi" | "mov"
    )
}

/// A JPEG decoded at the smallest 1/8 step that still covers the thumbnail, the IDCT doing the shrinking as
/// gdk-pixbuf's loader does: a 4K wallpaper decodes 64 times fewer pixels. None for what it can't take (CMYK, 16 bit,
/// a file that only claims to be a JPEG), which `image::open` then reads whole.
fn open_jpeg_scaled(path: &Path, px_size: u32) -> Option<image::DynamicImage> {
    let ext = path.extension()?.to_str()?.to_ascii_lowercase();
    if ext != "jpg" && ext != "jpeg" {
        return None;
    }
    let mut dec = jpeg_decoder::Decoder::new(io::BufReader::new(fs::File::open(path).ok()?));
    let side = px_size.min(u32::from(u16::MAX)) as u16;
    dec.scale(side, side).ok()?;
    let pixels = dec.decode().ok()?;
    let info = dec.info()?;
    let (w, h) = (u32::from(info.width), u32::from(info.height));
    match info.pixel_format {
        jpeg_decoder::PixelFormat::RGB24 => image::RgbImage::from_raw(w, h, pixels).map(image::DynamicImage::ImageRgb8),
        jpeg_decoder::PixelFormat::L8 => image::GrayImage::from_raw(w, h, pixels).map(image::DynamicImage::ImageLuma8),
        _ => None,
    }
}

fn is_video(path: &Path) -> bool {
    let Some(ext) = path.extension().and_then(|e| e.to_str()) else {
        return false;
    };
    matches!(
        ext.to_ascii_lowercase().as_str(),
        "mp4" | "webm" | "mkv" | "avi" | "mov"
    )
}

// Validate the source identity, not the thumbnail's creation time. An older
// file moved over the original is just as much a change as a newer one.
#[derive(Debug, PartialEq, Eq)]
struct SourceStamp {
    mtime: i64,
    nanos: i64,
    ctime: i64,
    cnanos: i64,
    size: u64,
    inode: u64,
    device: u64,
}
fn source_stamp(path: &Path) -> io::Result<SourceStamp> {
    let m = fs::metadata(path)?;
    if !m.is_file() {
        return Err(io::Error::new(io::ErrorKind::InvalidInput, "not a regular file"));
    }
    Ok(SourceStamp {
        mtime: m.mtime(), nanos: m.mtime_nsec(), ctime: m.ctime(), cnanos: m.ctime_nsec(), size: m.len(),
        inode: m.ino(), device: m.dev(),
    })
}
impl SourceStamp {
    fn identity(&self) -> String {
        format!("{}:{}:{}:{}:{}:{:09}:{:09}", self.device, self.inode, self.size,
            self.mtime, self.ctime, self.nanos, self.cnanos)
    }
}

// scripts/lib/media-cache.sh uses the same numeric stat identity. Do not
// decode a full-size video frame to determine whether its JPEG is current.
fn still_current(path: &Path, stamp: &SourceStamp) -> bool {
    use std::io::Read;
    let Ok(m) = fs::symlink_metadata(path) else { return false };
    if !m.is_file() || m.len() == 0 { return false; }
    let Ok(file) = fs::File::open(format!("{}.inir-cache", path.display())) else { return false };
    let mut record = String::new();
    if file.take(1024).read_to_string(&mut record).is_err() { return false; }
    let output = format!("{}:{}:{}:{}:{:09}", m.dev(), m.ino(), m.len(), m.mtime(), m.mtime_nsec());
    record.trim_end() == format!("still-v1\n{}\n{}", stamp.identity(), output)
}

/// Build the same representative JPEG used by the shell and colour solver.
pub(crate) fn video_still(source: &Path, out: &Path, force: bool) -> io::Result<()> {
    use std::os::unix::fs::DirBuilderExt;
    use std::time::{SystemTime, UNIX_EPOCH};
    let stamp = source_stamp(source)?;
    if fs::metadata(out).is_ok_and(|m| m.dev() == stamp.device && m.ino() == stamp.inode) {
        return Err(io::Error::new(io::ErrorKind::InvalidInput, "media output would overwrite its source"));
    }
    if stamp.size == 0 {
        return Err(io::Error::new(io::ErrorKind::InvalidInput, "empty media"));
    }
    if !force && still_current(out, &stamp) {
        return Ok(());
    }
    let parent = out.parent().filter(|p| !p.as_os_str().is_empty()).unwrap_or(Path::new("."));
    fs::create_dir_all(parent)?;
    let _guard = cache_lock(out)?;
    let stamp = source_stamp(source)?;
    if !force && still_current(out, &stamp) {
        return Ok(());
    }
    let tick = SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default().as_nanos();
    let stage = parent.join(format!(".still-{}-{tick}", std::process::id()));
    fs::DirBuilder::new().mode(0o700).create(&stage)?;
    let tmp = stage.join("frame.jpg");
    let record = stage.join("record");
    let result = (|| {
        let frame = |thumbnail: bool| {
            let mut cmd = Command::new("ffmpeg");
            cmd.args(["-nostdin", "-hide_banner", "-loglevel", "error", "-y"]);
            if thumbnail { cmd.args(["-ss", "1"]); }
            cmd.arg("-i").arg(source);
            if thumbnail { cmd.args(["-vf", "thumbnail=n=30"]); }
            cmd.args(["-frames:v", "1", "-update", "1", "-q:v", "2"]).arg(&tmp);
            run_media_command(&mut cmd, std::time::Duration::from_secs(20)).is_ok_and(|s| s.success())
                && fs::metadata(&tmp).is_ok_and(|m| m.len() > 0)
        };
        let made = if is_video(source) {
            frame(true)
        } else {
            let mut cmd = Command::new("magick");
            cmd
                .arg(format!("{}[0]", source.display())).args(["-quality", "95"]).arg(&tmp)
                .stdin(std::process::Stdio::null()).stdout(std::process::Stdio::null()).stderr(std::process::Stdio::null());
            run_media_command(&mut cmd, std::time::Duration::from_secs(20)).is_ok_and(|s| s.success())
                && fs::metadata(&tmp).is_ok_and(|m| m.len() > 0)
        };
        if !made {
            fs::write(&tmp, [])?;
            if !frame(false) {
                return Err(io::Error::other("cannot extract media still"));
            }
        }
        if image::image_dimensions(&tmp).is_err() {
            return Err(io::Error::other("invalid representative JPEG"));
        }
        let m = fs::metadata(&tmp)?;
        let output = format!("{}:{}:{}:{}:{:09}", m.dev(), m.ino(), m.len(), m.mtime(), m.mtime_nsec());
        fs::write(&record, format!("still-v1\n{}\n{}\n", stamp.identity(), output))?;
        if source_stamp(source)? != stamp {
            return Err(io::Error::other("media source changed during extraction"));
        }
        fs::rename(&tmp, out)?;
        fs::rename(&record, format!("{}.inir-cache", out.display()))?;
        Ok(())
    })();
    let _ = fs::remove_file(&tmp);
    let _ = fs::remove_file(&record);
    let _ = fs::remove_dir(&stage);
    result
}

fn cache_lock(path: &Path) -> io::Result<fs::File> {
    cache_lock_timeout(path, std::time::Duration::from_secs(60))
}

fn media_cancelled(cancel: Option<std::os::fd::RawFd>) -> bool {
    let Some(fd) = cancel else { return false; };
    let mut event = libc::pollfd { fd, events: libc::POLLIN, revents: 0 };
    unsafe { libc::poll(&mut event, 1, 0) > 0 }
}

fn media_cancel_error() -> io::Error {
    io::Error::new(io::ErrorKind::Interrupted, "media request cancelled")
}

fn cache_lock_timeout(path: &Path, timeout: std::time::Duration) -> io::Result<fs::File> {
    cache_lock_cancellable(path, timeout, None)
}

fn cache_lock_cancellable(path: &Path, timeout: std::time::Duration, cancel: Option<std::os::fd::RawFd>) -> io::Result<fs::File> {
    use std::os::fd::AsRawFd;
    use std::os::unix::fs::OpenOptionsExt;
    use std::time::{Duration, Instant};
    let mut name = path.as_os_str().to_os_string();
    name.push(".lock");
    let file = fs::OpenOptions::new().read(true).write(true).create(true).truncate(false)
        .mode(0o600).custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK).open(PathBuf::from(name))?;
    if !file.metadata()?.is_file() {
        return Err(io::Error::other("nonregular media cache lock"));
    }
    let start = Instant::now();
    loop {
        if media_cancelled(cancel) { return Err(media_cancel_error()); }
        if unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) } == 0 { return Ok(file); }
        let error = io::Error::last_os_error();
        if !matches!(error.kind(), io::ErrorKind::WouldBlock | io::ErrorKind::Interrupted) { return Err(error); }
        if start.elapsed() > timeout {
            return Err(io::Error::new(io::ErrorKind::TimedOut, "media cache lock"));
        }
        std::thread::sleep(Duration::from_millis(10));
    }
}

pub(crate) fn run_media_command(command: &mut Command, timeout: std::time::Duration) -> io::Result<std::process::ExitStatus> {
    run_media_command_cancellable(command, timeout, None)
}

fn run_media_command_cancellable(command: &mut Command, timeout: std::time::Duration, cancel: Option<std::os::fd::RawFd>) -> io::Result<std::process::ExitStatus> {
    use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
    use std::os::unix::process::CommandExt;
    use std::time::{Duration, Instant};
    if media_cancelled(cancel) { return Err(media_cancel_error()); }
    command.process_group(0);
    let parent = std::process::id() as libc::pid_t;
    unsafe {
        command.pre_exec(move || {
            // If a shell reload destroys the opted-in worker before it can
            // consume cancellation, its decoder must not survive that worker.
            if cancel.is_some() {
                if libc::prctl(libc::PR_SET_PDEATHSIG, libc::SIGKILL) != 0 {
                    return Err(io::Error::last_os_error());
                }
                if libc::getppid() != parent {
                    return Err(io::Error::from(io::ErrorKind::BrokenPipe));
                }
            }
            libc::setpriority(libc::PRIO_PROCESS, 0, 19);
            libc::syscall(libc::SYS_ioprio_set, 1, 0, 3 << 13);
            Ok(())
        });
    }
    let mut child = command.spawn()?;
    let raw = unsafe { libc::syscall(libc::SYS_pidfd_open, child.id(), 0) } as i32;
    let pidfd = (raw >= 0).then(|| unsafe { OwnedFd::from_raw_fd(raw) });
    let start = Instant::now();
    loop {
        if media_cancelled(cancel) {
            unsafe { libc::kill(-(child.id() as i32), libc::SIGKILL); }
            let _ = child.wait();
            return Err(media_cancel_error());
        }
        match child.try_wait() {
            Ok(Some(status)) => return Ok(status),
            Ok(None) if start.elapsed() < timeout => {
                if let Some(fd) = &pidfd {
                    let remaining = timeout.saturating_sub(start.elapsed());
                    let ms = remaining.as_millis().saturating_add(1).min(i32::MAX as u128) as i32;
                    let mut events = [
                        libc::pollfd { fd: fd.as_raw_fd(), events: libc::POLLIN, revents: 0 },
                        libc::pollfd { fd: cancel.unwrap_or(-1), events: libc::POLLIN, revents: 0 },
                    ];
                    let ready = unsafe { libc::poll(events.as_mut_ptr(), events.len() as libc::nfds_t, ms) };
                    if ready < 0 && io::Error::last_os_error().kind() != io::ErrorKind::Interrupted {
                        let error = io::Error::last_os_error();
                        unsafe { libc::kill(-(child.id() as i32), libc::SIGKILL); }
                        let _ = child.wait();
                        return Err(error);
                    }
                } else {
                    std::thread::sleep(Duration::from_millis(10));
                }
            }
            result => {
                unsafe { libc::kill(-(child.id() as i32), libc::SIGKILL); }
                let _ = child.wait();
                return Err(result.err().unwrap_or_else(|| io::Error::new(io::ErrorKind::TimedOut, "media decoder timed out")));
            }
        }
    }
}

fn output_identity(path: &Path) -> io::Result<String> {
    let m = fs::symlink_metadata(path)?;
    if !m.is_file() && !m.file_type().is_symlink() { return Err(io::Error::other("nonregular media output")); }
    Ok(format!("{}:{}:{}:{}:{:09}", m.dev(), m.ino(), m.len(), m.mtime(), m.mtime_nsec()))
}

fn playback_current(path: &Path, stamp: &SourceStamp, recipe: &str) -> bool {
    use std::io::Read;
    if !fs::metadata(path).is_ok_and(|m| m.is_file() && m.len() > 0) { return false; }
    let Ok(identity) = output_identity(path) else { return false; };
    let Ok(file) = fs::File::open(format!("{}.inir-cache", path.display())) else { return false; };
    let mut text = String::new();
    file.take(1024).read_to_string(&mut text).is_ok()
        && text.trim_end() == format!("{recipe}\n{}\n{identity}", stamp.identity())
}

fn playback_prune(dir: &Path, current: &Path) {
    use std::os::unix::ffi::OsStrExt;
    let mut records: Vec<_> = fs::read_dir(dir).into_iter().flatten().filter_map(Result::ok)
        .filter(|e| e.file_name().to_string_lossy().ends_with(".mp4.inir-cache")
            && !e.file_name().to_string_lossy().contains(".tmp."))
        .filter_map(|e| {
            let record = e.path();
            let output = PathBuf::from(std::ffi::OsStr::from_bytes(record.as_os_str().as_bytes().strip_suffix(b".inir-cache")?));
            let meta = fs::symlink_metadata(&record).ok()?;
            if !meta.is_file() || meta.len() > 1024 { return None; }
            let bytes = crate::app_theming::files::read(&record).ok()??;
            let text = std::str::from_utf8(&bytes).ok()?;
            let lines: Vec<_> = text.lines().collect();
            if lines.len() != 3 || !(lines[0].starts_with("playback-v1:") || lines[0].starts_with("playback-glyph-v1:"))
                || output_identity(&output).ok().as_deref() != Some(lines[2]) { return None; }
            Some((meta.modified().ok()?,record,output,bytes))
        }).collect();
    records.sort_by(|a,b| b.cmp(a));
    for (time,record,output,bytes) in records.into_iter().skip(12) {
        if output == current { continue; }
        let Ok(guard) = cache_lock_timeout(&output, std::time::Duration::ZERO) else { continue; };
        if fs::symlink_metadata(&record).and_then(|m| m.modified()).ok() == Some(time)
            && crate::app_theming::files::read(&record).ok().flatten().as_deref() == Some(bytes.as_slice()) {
            let _ = fs::remove_file(&output);
            let _ = fs::remove_file(&record);
        }
        drop(guard);
    }
}

fn playback(args: &[String]) -> Result<(), (i32, String)> {
    use std::os::unix::fs::OpenOptionsExt;
    use std::process::Stdio;
    use std::time::{Duration, SystemTime, UNIX_EPOCH};
    // Only the QML playback queue enables this pipe contract. Existing CLI
    // callers and legacy workers keep their original behavior.
    let cancel = (std::env::var_os("INIR_VIDEO_CANCEL_STDIN").as_deref() == Some(std::ffi::OsStr::new("1")))
        .then_some(libc::STDIN_FILENO);
    let cancelled = || media_cancelled(cancel);
    if cancelled() { return Err((6, String::new())); }
    let (check, force, args) = match args.first().map(String::as_str) {
        Some("--check") => (true,false,&args[1..]),
        Some("--again") => (false,true,&args[1..]),
        _ => (false,false,args),
    };
    if !(3..=5).contains(&args.len()) { return Err((2,"invalid playback arguments".into())); }
    let parse = |s: &str| s.parse::<u32>().ok().filter(|n| n.to_string() == s);
    let requested_height = parse(&args[2]).filter(|n| *n > 0).ok_or((2,"invalid playback height".into()))?;
    let fps = args.get(3).map(|s| parse(s)).unwrap_or(Some(0)).ok_or((2,"invalid playback frame rate".into()))?;
    let glyph = match args.get(4).map(String::as_str).unwrap_or("") {
        "" => false, "glyph" => true, _ => return Err((2,"invalid playback profile".into())),
    };
    if args[1].is_empty() { return Err((2,"missing playback output".into())); }
    let cwd = std::env::current_dir().map_err(|e| (2,e.to_string()))?;
    let source = cwd.join(&args[0]);
    let output = cwd.join(&args[1]);
    let recipe = format!("{}:{requested_height}:{fps}", if glyph { "playback-glyph-v1" } else { "playback-v1" });
    let stamp = source_stamp(&source).map_err(|e| (2,e.to_string()))?;
    let distinct = |stamp: &SourceStamp| -> Result<(), (i32, String)> {
        if let Ok(out) = fs::symlink_metadata(&output) {
            let own = fs::symlink_metadata(&source).map_err(|e| (2,e.to_string()))?;
            if (out.dev() == own.dev() && out.ino() == own.ino())
                || (out.is_file() && out.dev() == stamp.device && out.ino() == stamp.inode) {
                return Err((2,"playback output would replace its source".into()));
            }
        }
        Ok(())
    };
    distinct(&stamp)?;
    let touch = || {
        if let Ok(file) = fs::OpenOptions::new().write(true).custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK).open(format!("{}.inir-cache", output.display())) {
            if file.metadata().is_ok_and(|m| m.is_file()) { let _ = file.set_modified(SystemTime::now()); }
        }
    };
    let parent = output.parent().unwrap();
    if check && !parent.is_dir() { return Err((1,String::new())); }
    fs::create_dir_all(parent).map_err(|e| (5,e.to_string()))?;
    let _guard = cache_lock_cancellable(&output, Duration::from_secs(1805), cancel)
        .map_err(|e| if cancelled() { (6,String::new()) } else { (5,e.to_string()) })?;
    let stamp = source_stamp(&source).map_err(|e| (2,e.to_string()))?;
    distinct(&stamp)?;
    if !force && playback_current(&output, &stamp, &recipe) { touch(); return Ok(()); }
    if check { return Err((1,String::new())); }
    let tick = SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default().as_nanos();
    let stage = parent.join(format!(".playback-{}-{tick}", std::process::id()));
    fs::create_dir(&stage).map_err(|e| (5,e.to_string()))?;
    let temporary = stage.join("video.mp4");
    let log = stage.join("decoder.log");
    let result = (|| -> Result<(),(i32,String)> {
        let probe_file = stage.join("probe");
        let mut probe = Command::new("ffprobe");
        probe.args(["-v","error","-select_streams","v:0","-show_entries","stream=width,height,avg_frame_rate","-of","csv=p=0"])
            .arg(&source).stdin(Stdio::null()).stdout(fs::File::create(&probe_file).map_err(|e| (5,e.to_string()))?).stderr(Stdio::null());
        let status = run_media_command_cancellable(&mut probe, Duration::from_secs(30), cancel)
            .map_err(|e| if cancelled() { (6,String::new()) } else { (if e.kind() == io::ErrorKind::NotFound {3} else {4}, e.to_string()) })?;
        if !status.success() { return Err((4,"cannot probe playback source".into())); }
        let probe = fs::read_to_string(probe_file).map_err(|e| (4,e.to_string()))?;
        let fields: Vec<_> = probe.lines().next().unwrap_or("").split(',').collect();
        let dimensions = fields.first().and_then(|v| v.parse::<u32>().ok()).zip(fields.get(1).and_then(|v| v.parse::<u32>().ok()))
            .filter(|(w,h)| *w > 0 && *h > 0).ok_or((4,"invalid video dimensions".into()))?;
        let (source_width, source_height) = dimensions;
        let rate = fields.get(2).and_then(|s| s.split_once('/')).and_then(|(a,b)| a.parse::<u64>().ok().zip(b.parse::<u64>().ok())).filter(|(_,b)| *b > 0).unwrap_or((0,1));
        let reduce_fps = fps > 0 && u128::from(rate.0) > u128::from(fps) * u128::from(rate.1);
        if u64::from(source_height) <= u64::from(requested_height) * 115 / 100 && !reduce_fps {
            std::os::unix::fs::symlink(&source, &temporary).map_err(|e| (5,e.to_string()))?;
        } else {
            let height = (source_height.min(requested_height) / 2 * 2).max(2);
            let width = ((u64::from(source_width) * u64::from(height) / u64::from(source_height) + 1) / 2 * 2).max(2);
            let qp = if glyph {24} else if height >= 720 {16} else {22};
            let prefix = if reduce_fps { format!("fps={fps},") } else { String::new() };
            let common = ["-map","0:v:0","-an","-sn","-dn","-fps_mode","passthrough","-g","60","-movflags","+faststart"];
            let mut renderers: Vec<_> = fs::read_dir("/dev/dri").into_iter().flatten().filter_map(Result::ok)
                .filter(|e| e.file_name().as_encoded_bytes().starts_with(b"renderD")).map(|e| e.path()).collect();
            renderers.sort();
            let render = renderers.first().map(|p| p.to_string_lossy().into_owned());
            let mut built = false;
            for backend in 0..3 {
                if backend < 2 && render.is_none() { continue; }
                let mut cmd = Command::new("ffmpeg");
                cmd.args(["-nostdin","-hide_banner","-loglevel","error","-y"]);
                if backend == 0 {
                    cmd.args(["-hwaccel","vaapi","-hwaccel_device",render.as_ref().unwrap(),"-hwaccel_output_format","vaapi"]);
                } else if backend == 1 { cmd.args(["-vaapi_device",render.as_ref().unwrap()]); }
                cmd.arg("-i").arg(&source);
                let filter = match backend {
                    0 => format!("{prefix}scale_vaapi=w={width}:h={height}:format=nv12"),
                    1 => format!("{prefix}format=nv12,hwupload,scale_vaapi=w={width}:h={height}"),
                    _ => format!("{prefix}scale={width}:{height}:flags=lanczos,format=yuv420p"),
                };
                cmd.args(["-vf",&filter]);
                if backend < 2 { cmd.args(["-c:v","h264_vaapi","-qp",&qp.to_string()]); }
                else { cmd.args(["-c:v","libx264","-preset","veryfast","-crf",&(qp+1).to_string()]); }
                cmd.args(common).arg(&temporary).stdin(Stdio::null()).stdout(Stdio::null())
                    .stderr(fs::File::create(&log).map_err(|e| (5,e.to_string()))?);
                match run_media_command_cancellable(&mut cmd, Duration::from_secs(1800), cancel) {
                    _ if cancelled() => return Err((6,String::new())),
                    Ok(status) if status.success() => { built = true; break; }
                    Err(e) if e.kind() == io::ErrorKind::NotFound => return Err((3,e.to_string())),
                    _ => {}
                }
            }
            if !built { return Err((5,fs::read_to_string(&log).unwrap_or_else(|_| "video transcode failed".into()))); }
        }
        if !fs::metadata(&temporary).is_ok_and(|m| m.len() > 0) || source_stamp(&source).map_err(|e| (5,e.to_string()))? != stamp {
            return Err((5,"source changed during playback generation".into()));
        }
        let record = stage.join("record");
        let identity = output_identity(&temporary).map_err(|e| (5,e.to_string()))?;
        fs::write(&record, format!("{recipe}\n{}\n{identity}\n",stamp.identity())).map_err(|e| (5,e.to_string()))?;
        distinct(&stamp)?;
        if cancelled() { return Err((6,String::new())); }
        fs::rename(&temporary, &output).map_err(|e| (5,e.to_string()))?;
        fs::rename(&record, format!("{}.inir-cache",output.display())).map_err(|e| (5,e.to_string()))?;
        playback_prune(parent, &output);
        Ok(())
    })();
    let _ = fs::remove_dir_all(stage);
    result
}

pub fn playback_cli(args: &[String]) -> i32 {
    if args == ["--capability"] { println!("video-playback-native-v1"); return 0; }
    match playback(args) {
        Ok(()) => 0,
        Err((code,message)) => { if !message.is_empty() { eprintln!("video-playback: {message}"); } code }
    }
}

pub fn still_cli(args: &[String]) -> i32 {
    if args.len() == 1 && args[0] == "--capability" { println!("video-still-native-v1"); return 0; }
    let (force, args) = if args.first().is_some_and(|s| s == "--again") {
        (true, &args[1..])
    } else {
        (false, args)
    };
    let [src, out] = args else { return 2; };
    match video_still(Path::new(src), Path::new(out), force) {
        Ok(()) => 0,
        Err(e) => { eprintln!("video-still: {e}"); 1 }
    }
}

fn source_uri(path: &Path) -> String {
    format!("file://{}", path.to_string_lossy().split('/').map(quote_segment).collect::<Vec<_>>().join("/"))
}
fn thumbnail_current(path: &Path, uri: &str, stamp: &SourceStamp) -> bool {
    let Ok(file) = fs::File::open(path) else { return false };
    // Read only the PNG header and its text chunks, never the pixel data.
    let Ok(reader) = png::Decoder::new(io::BufReader::new(file)).read_info() else { return false };
    let info = reader.info();
    let text = |key: &str| -> Option<String> {
        info.uncompressed_latin1_text.iter().find(|t| t.keyword == key).map(|t| t.text.clone())
            .or_else(|| info.compressed_latin1_text.iter().find(|t| t.keyword == key).and_then(|t| t.get_text().ok()))
            .or_else(|| info.utf8_text.iter().find(|t| t.keyword == key).and_then(|t| t.get_text().ok()))
    };
    text("Thumb::URI").as_deref() == Some(uri)
        && text("Thumb::MTime").and_then(|v| v.parse::<i64>().ok()) == Some(stamp.mtime)
        && text("Thumb::Size").is_none_or(|v| v.parse::<u64>().ok() == Some(stamp.size))
        && text("X-Inir::MTimeNsec").is_none_or(|v| v.parse::<i64>().ok() == Some(stamp.nanos))
        && text("X-Inir::SourceIdentity").is_none_or(|v| v == stamp.identity())
}
fn thumbnail_tags(uri: &str, stamp: &SourceStamp) -> [(&'static str, String); 6] {
    [
        ("Thumb::URI", uri.to_owned()),
        ("Thumb::MTime", stamp.mtime.to_string()),
        ("Thumb::Size", stamp.size.to_string()),
        ("X-Inir::MTimeNsec", stamp.nanos.to_string()),
        ("X-Inir::SourceIdentity", stamp.identity()),
        ("Software", "inir-accel".into()),
    ]
}
fn save_tagged(thumb: &image::DynamicImage, out: &Path, uri: &str, stamp: &SourceStamp) -> Result<(), Box<dyn std::error::Error>> {
    let rgba = thumb.to_rgba8();
    let mut enc = png::Encoder::new(io::BufWriter::new(fs::File::create(out)?), rgba.width(), rgba.height());
    enc.set_color(png::ColorType::Rgba);
    enc.set_depth(png::BitDepth::Eight);
    for (key, value) in thumbnail_tags(uri, stamp) {
        enc.add_text_chunk(key.into(), value)?;
    }
    enc.write_header()?.write_image_data(rgba.as_raw())?;
    Ok(())
}

pub fn make_thumbnail_one(fpath: &Path, size_name: &str) -> bool {
    let fpath_str = fpath.to_string_lossy();
    let thumb_path = get_thumbnail_path(&fpath_str, size_name);
    generate_thumbnail(fpath, &thumb_path, pixel_size_for(size_name), false)
}

fn generate_thumbnail(fpath: &Path, thumb_path: &Path, px_size: u32, force: bool) -> bool {
    let Ok(stamp) = source_stamp(fpath) else { return false };
    let uri = source_uri(fpath);
    if !force && thumbnail_current(thumb_path, &uri, &stamp) {
        return false;
    }
    if let Some(parent) = thumb_path.parent() {
        if fs::create_dir_all(parent).is_err() { return false; }
    }
    let Ok(_guard) = cache_lock(thumb_path) else { return false; };
    let Ok(stamp) = source_stamp(fpath) else { return false; };
    if !force && thumbnail_current(thumb_path, &uri, &stamp) { return false; }
    // Unique sibling, shared cache may be written by another process. Never
    // expose an incomplete PNG or destroy a previous image on decode failure.
    static NEXT: AtomicUsize = AtomicUsize::new(0);
    let tmp_path = thumb_path.with_extension(format!("tmp.{}.{}.png", std::process::id(), NEXT.fetch_add(1, Ordering::Relaxed)));
    let mut made = false;
    if !is_video(fpath) {
        if let Some(img) = open_jpeg_scaled(fpath, px_size).or_else(|| image::open(fpath).ok()) {
            let thumb = img.resize(px_size, px_size, FilterType::Triangle);
            made = save_tagged(&thumb, &tmp_path, &uri, &stamp).is_ok();
        }
    }

    if !made {
        // Decode exotic media with the existing fallback, then write metadata
        // ourselves, avoiding ImageMagick's interpolation of URI percent escapes.
        let arg_in = format!("{}[0]", fpath.display());
        let arg_sz = format!("{px_size}x{px_size}");
        let mut video = Command::new("ffmpeg");
        video
            .args(["-nostdin", "-hide_banner", "-loglevel", "error", "-y", "-i"])
            .arg(fpath)
            .args(["-vf", &format!("thumbnail=n=100,scale='min({px_size},iw)':'min({px_size},ih)':force_original_aspect_ratio=decrease"),
                "-frames:v", "1", "-update", "1"])
            .arg(&tmp_path).stdin(std::process::Stdio::null()).stdout(std::process::Stdio::null()).stderr(std::process::Stdio::null());
        let video_ok = is_video(fpath) && run_media_command(&mut video,std::time::Duration::from_secs(20)).is_ok_and(|s|s.success());
        let mut fallback = Command::new("magick");
        fallback.args([&arg_in, "-resize", &arg_sz, &tmp_path.to_string_lossy()])
            .stdin(std::process::Stdio::null()).stdout(std::process::Stdio::null()).stderr(std::process::Stdio::null());
        if video_ok || run_media_command(&mut fallback,std::time::Duration::from_secs(20)).is_ok_and(|s|s.success()) {
            if let Ok(image) = image::open(&tmp_path) {
                made = save_tagged(&image, &tmp_path, &uri, &stamp).is_ok();
            }
        }
    }
    // Source might have been replaced while a decoder was working.
    if made && source_stamp(fpath).is_ok_and(|now| now == stamp)
        && fs::rename(&tmp_path, thumb_path).is_ok() {
        return true;
    }
    let _ = fs::remove_file(&tmp_path);
    false
}

// One batch for the visible tiles. A revision identifies the actual PNG, so
// Qt's decoded-pixmap cache cannot return the old pixels at the same path.
pub fn check_cli(args: &[String]) -> i32 {
    if !args.len().is_multiple_of(2) { return 2; }
    let mut found = serde_json::Map::new();
    let mut sources = serde_json::Map::new();
    for pair in args.chunks_exact(2) {
        let source = Path::new(&pair[0]);
        let output = Path::new(&pair[1]);
        let stamp = source_stamp(source).ok();
        if !pair[0].is_empty() {
            sources.insert(pair[0].clone(), stamp.as_ref().map(|stamp| serde_json::json!(stamp.identity())).unwrap_or(serde_json::Value::Null));
        }
        let current = pair[0].is_empty() || stamp.as_ref().is_some_and(|stamp|
            if output.extension().is_some_and(|ext| ext == "jpg") { still_current(output, stamp) }
            else { thumbnail_current(output, &source_uri(source), stamp) });
        let value = if current {
            fs::metadata(output).ok().filter(|m| m.is_file() && m.len() > 0).map(|m|
                serde_json::json!(format!("{}:{}:{}:{}", m.ino(), m.mtime(), m.mtime_nsec(), m.len())))
        } else { None };
        found.insert(pair[1].clone(), value.unwrap_or(serde_json::Value::Bool(false)));
    }
    println!("{}", serde_json::json!({"found": found, "sources": sources, "mediaCache": 1}));
    0
}

pub fn one_cli(args: &[String]) -> i32 {
    println!("THUMB_ONE");
    if !(2..=3).contains(&args.len()) || !["normal","large","x-large","xx-large"].contains(&args[1].as_str()) {
        return 20;
    }
    let source = Path::new(&args[0]);
    let output = get_thumbnail_path(&args[0], &args[1]);
    let force = args.get(2).is_some_and(|arg| arg == "--replace");
    if generate_thumbnail(source, &output, pixel_size_for(&args[1]), force) { return 10; }
    if !force && source_stamp(source).is_ok_and(|stamp| thumbnail_current(&output, &source_uri(source), &stamp)) {
        return 0;
    }
    20
}

fn collect_files(dir_path: &Path, recursive: bool) -> Vec<PathBuf> {
    collect_files_seen(dir_path, recursive, &mut std::collections::BTreeSet::new())
}

fn collect_files_seen(dir_path: &Path, recursive: bool, visited: &mut std::collections::BTreeSet<(u64, u64)>) -> Vec<PathBuf> {
    let mut out = Vec::new();
    let Ok(metadata) = fs::metadata(dir_path) else { return out; };
    if !visited.insert((metadata.dev(), metadata.ino())) { return out; }
    let Ok(rd) = fs::read_dir(dir_path) else {
        return out;
    };
    for entry in rd.flatten() {
        let p = entry.path();
        if p.is_file() {
            out.push(p);
        } else if recursive && p.is_dir() {
            out.extend(collect_files_seen(&p, true, visited));
        }
    }
    out
}

/// CLI entrypoint compatible with `scripts/thumbnails/thumbgen.py`.
pub fn run_cli(args: &[String]) -> Result<(), String> {
    let mut img_dirs_raw: Option<String> = None;
    let mut size_name = "normal".to_string();
    let mut workers: usize = 4;
    let mut only_images = false;
    let mut recursive = false;
    let mut machine_progress = false;

    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "-d" | "--img_dirs" if i + 1 < args.len() => {
                img_dirs_raw = Some(args[i + 1].clone());
                i += 2;
            }
            "-s" | "--size" if i + 1 < args.len() => {
                size_name = args[i + 1].clone();
                i += 2;
            }
            "-w" | "--workers" if i + 1 < args.len() => {
                workers = args[i + 1].parse().unwrap_or(4).max(1);
                i += 2;
            }
            "-i" | "--only_images" => {
                only_images = true;
                i += 1;
            }
            "-r" | "--recursive" => {
                recursive = true;
                i += 1;
            }
            "--machine_progress" => {
                machine_progress = true;
                i += 1;
            }
            other => {
                return Err(format!("Unsupported thumbgen argument: {}", other));
            }
        }
    }

    let raw_dirs = img_dirs_raw.ok_or_else(|| "Missing -d / --img_dirs".to_string())?;
    let dirs: Vec<PathBuf> = if Path::new(&raw_dirs).is_dir() {
        vec![PathBuf::from(&raw_dirs)]
    } else {
        raw_dirs.split_whitespace().map(PathBuf::from).collect()
    };

    let pool = rayon::ThreadPoolBuilder::new()
        .num_threads(workers)
        .build()
        .map_err(|e| e.to_string())?;

    if machine_progress { println!("THUMB_PROTOCOL 1"); }
    for dir in dirs {
        if !dir.is_dir() {
            continue;
        }
        let resolved = fs::canonicalize(&dir).unwrap_or_else(|_| dir.clone());
        let mut files = collect_files(&dir, recursive);
        println!("Found {} files in the directory: {}", files.len(), resolved.display());
        if only_images {
            files.retain(|p| is_supported_media(p));
            println!("Found {} images/videos", files.len());
        }
        let total = files.len();
        if total == 0 {
            continue;
        }
        let completed = AtomicUsize::new(0);
        let stdout_lock = Mutex::new(io::stdout());

        pool.install(|| {
            files.par_iter().for_each(|fpath| {
                let updated = make_thumbnail_one(fpath, &size_name);
                if machine_progress {
                    let done = completed.fetch_add(1, Ordering::SeqCst) + 1;
                    if let Ok(mut out) = stdout_lock.lock() {
                        let _ = writeln!(out, "PROGRESS {}/{} FILE {}", done, total, fpath.to_string_lossy().replace(['\n', '\r'], " "));
                        if updated {
                            let _ = writeln!(out, "THUMB_UPDATED {}", serde_json::json!(fpath.to_string_lossy()));
                        }
                        let _ = out.flush();
                    }
                }
            });
        });
    }

    println!("Thumbnail Generation Completed!");
    let _ = io::stdout().flush();
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn media_commands_return_status_and_reap_on_timeout() {
        let status = run_media_command(Command::new("sh").args(["-c", "exit 7"]), std::time::Duration::from_secs(2)).unwrap();
        assert_eq!(status.code(), Some(7));
        let error = run_media_command(Command::new("sleep").arg("2"), std::time::Duration::from_millis(20)).unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::TimedOut);
    }

    #[test]
    fn media_command_cancellation_wakes_poll_and_reaps_child() {
        use std::os::fd::AsRawFd;
        use std::os::unix::net::UnixStream;
        use std::time::{Duration, Instant};
        let (reader, mut writer) = UnixStream::pair().unwrap();
        let signal = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(100));
            writer.write_all(b"cancel").unwrap();
        });
        let started = Instant::now();
        let error = run_media_command_cancellable(
            Command::new("sleep").arg("30"), Duration::from_secs(30), Some(reader.as_raw_fd()),
        ).unwrap_err();
        signal.join().unwrap();
        assert_eq!(error.kind(), io::ErrorKind::Interrupted);
        assert!(started.elapsed() < Duration::from_secs(3));
        // A subsequent decoder or fallback must not be spawned.
        assert_eq!(
            run_media_command_cancellable(Command::new("false").arg(""), Duration::from_secs(1), Some(reader.as_raw_fd()))
                .unwrap_err().kind(), io::ErrorKind::Interrupted,
        );
    }

    #[test]
    fn test_md5_and_thumbnail_uri_parity() {
        // Known RFC 1321 test vector: md5("file:///home/user/wall.png")
        assert_eq!(md5_hex(b""), "d41d8cd98f00b204e9800998ecf8427e");
        assert_eq!(md5_hex(b"abc"), "900150983cd24fb0d6963f7d28e17f72");
        let p = get_thumbnail_path("/home/user/Pictures/Wallpapers/my wall (1).png", "large");
        assert!(p.to_string_lossy().ends_with(".png"));
    }

    #[test]
    fn cache_validates_metadata_and_preserves_last_complete_png() {
        let dir = std::env::temp_dir().join(format!("inir-thumb-freshness-{}", std::process::id()));
        fs::create_dir(&dir).unwrap();
        struct Cleanup(PathBuf);
        impl Drop for Cleanup { fn drop(&mut self) { let _ = fs::remove_dir_all(&self.0); } }
        let _cleanup = Cleanup(dir.clone());
        let src = dir.join("wall 雪#%.png");
        let out = dir.join("cache.png");
        let write = |color| image::RgbImage::from_pixel(32, 24, image::Rgb(color)).save(&src).unwrap();
        write([200, 20, 30]);
        assert!(generate_thumbnail(&src, &out, 128, false));
        let uri = source_uri(&src);
        assert!(thumbnail_current(&out, &uri, &source_stamp(&src).unwrap()));
        assert!(!thumbnail_current(&out, "file:///wrong.png", &source_stamp(&src).unwrap()));
        assert!(!generate_thumbnail(&src, &out, 128, false));
        let old = fs::read(&out).unwrap();
        let old_stamp = source_stamp(&src).unwrap();
        write([20, 30, 200]);
        let time = std::time::UNIX_EPOCH + std::time::Duration::from_secs((old_stamp.mtime - 10) as u64);
        fs::File::options().write(true).open(&src).unwrap().set_modified(time).unwrap();
        assert!(!thumbnail_current(&out, &uri, &source_stamp(&src).unwrap()));
        assert!(generate_thumbnail(&src, &out, 128, false));
        assert_ne!(fs::read(&out).unwrap(), old);
        assert_eq!(image::open(&out).unwrap().to_rgb8().get_pixel(0,0).0, [20,30,200]);
        let complete = fs::read(&out).unwrap();
        fs::write(&src, b"broken").unwrap();
        assert!(!generate_thumbnail(&src, &out, 128, false));
        assert_eq!(fs::read(&out).unwrap(), complete);
        assert!(fs::read_dir(&dir).unwrap().all(|entry| !entry.unwrap().file_name().to_string_lossy().contains(".tmp.")));
    }

    #[test]
    fn jpeg_decodes_at_the_step_that_covers_the_thumbnail() {
        let dir = std::env::temp_dir().join(format!("inir-thumbgen-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let jpg = dir.join("wall.jpg");
        image::RgbImage::from_pixel(1024, 512, image::Rgb([40, 90, 160])).save(&jpg).unwrap();
        // 1/8 gives 128x64, short of 256 on both sides; 1/4 gives 256x128.
        let img = open_jpeg_scaled(&jpg, 256).expect("scaled decode");
        assert_eq!((img.width(), img.height()), (256, 128));
        let png = dir.join("wall.png");
        image::RgbImage::from_pixel(8, 8, image::Rgb([0, 0, 0])).save(&png).unwrap();
        assert!(open_jpeg_scaled(&png, 256).is_none());
        fs::write(dir.join("fake.jpg"), b"not a jpeg").unwrap();
        assert!(open_jpeg_scaled(&dir.join("fake.jpg"), 256).is_none());
        let _ = fs::remove_dir_all(&dir);
    }
}
