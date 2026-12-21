//! Sample one synthetic marker on a private Linux Xvfb display.
//! Build with rustc --edition=2024 -D warnings benchmarks/xvfb_pixel.rs.
use std::{
    env,
    ffi::{CString, c_char, c_int, c_long, c_uint, c_ulong, c_void},
    io::{self, BufRead, Read, Write},
    process::ExitCode,
    ptr::NonNull,
    thread,
    time::{Duration, Instant},
};

// This FFI timespec uses the Linux 64-bit C ABI.
#[cfg(not(all(target_os = "linux", target_pointer_width = "64")))]
compile_error!("xvfb_pixel requires 64-bit Linux");

type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;

const TRUE_COLOR: c_int = 4;
const Z_PIXMAP: c_int = 2;
const CLOCK_MONOTONIC: c_int = 1;
const WAIT: Duration = Duration::from_secs(4);
const POLL: Duration = Duration::from_micros(500);

#[repr(C)]
struct Visual {
    extensions: *mut c_void,
    visual_id: c_ulong,
    class: c_int,
    red_mask: c_ulong,
    green_mask: c_ulong,
    blue_mask: c_ulong,
    bits_per_rgb: c_int,
    map_entries: c_int,
}

#[link(name = "X11")]
unsafe extern "C" {
    fn XOpenDisplay(name: *const c_char) -> *mut c_void;
    fn XCloseDisplay(display: *mut c_void) -> c_int;
    fn XDefaultScreen(display: *mut c_void) -> c_int;
    fn XDefaultRootWindow(display: *mut c_void) -> c_ulong;
    fn XDefaultVisual(display: *mut c_void, screen: c_int) -> *const Visual;
    fn XDefaultDepth(display: *mut c_void, screen: c_int) -> c_int;
    fn XDisplayWidth(display: *mut c_void, screen: c_int) -> c_int;
    fn XDisplayHeight(display: *mut c_void, screen: c_int) -> c_int;
    fn XGetImage(
        display: *mut c_void,
        window: c_ulong,
        x: c_int,
        y: c_int,
        width: c_uint,
        height: c_uint,
        plane_mask: c_ulong,
        format: c_int,
    ) -> *mut c_void;
    fn XGetPixel(image: *mut c_void, x: c_int, y: c_int) -> c_ulong;
    fn XDestroyImage(image: *mut c_void) -> c_int;
}

#[repr(C)]
struct Timespec {
    seconds: c_long,
    nanoseconds: c_long,
}

unsafe extern "C" {
    fn clock_gettime(clock: c_int, result: *mut Timespec) -> c_int;
}

struct Display(NonNull<c_void>);

impl Drop for Display {
    fn drop(&mut self) {
        // SAFETY: The guard uniquely owns this live XOpenDisplay connection.
        unsafe { XCloseDisplay(self.0.as_ptr()) };
    }
}

struct Pixel {
    display: Display,
    root: c_ulong,
    xy: [c_int; 2],
    masks: [c_ulong; 3],
}

fn local_display(name: &str) -> bool {
    let digits = |part: &str| !part.is_empty() && part.bytes().all(|byte| byte.is_ascii_digit());
    let Some(number) = name.strip_prefix(':') else {
        return false;
    };
    match number.split_once('.') {
        Some((display, screen)) => digits(display) && digits(screen),
        None => digits(number),
    }
}

impl Pixel {
    fn open(name: &str, xy: [c_int; 2]) -> Result<Self> {
        if !local_display(name) {
            return Err("DISPLAY must name a local Xvfb display (:N or :N.S)".into());
        }
        let name = CString::new(name)?;
        // SAFETY: The explicit display name is NUL terminated and lives through the call.
        let display = Display(
            NonNull::new(unsafe { XOpenDisplay(name.as_ptr()) })
                .ok_or("could not connect to the local Xvfb display")?,
        );
        let handle = display.0.as_ptr();
        // SAFETY: These accessors borrow the live connection. The returned Visual is
        // owned by Xlib and is read only while the connection remains open.
        let (root, depth, width, height, visual) = unsafe {
            let screen = XDefaultScreen(handle);
            (
                XDefaultRootWindow(handle),
                XDefaultDepth(handle, screen),
                XDisplayWidth(handle, screen),
                XDisplayHeight(handle, screen),
                XDefaultVisual(handle, screen).as_ref(),
            )
        };
        let visual = visual.ok_or("display has no default visual")?;
        if !matches!(depth, 24 | 32) || visual.class != TRUE_COLOR {
            return Err("expected a 24-bit or 32-bit TrueColor display".into());
        }
        let masks = [visual.red_mask, visual.green_mask, visual.blue_mask];
        let mut used = 0;
        for mask in masks {
            if mask == 0
                || mask >> mask.trailing_zeros() != 0xff
                || mask & used != 0
                || (mask as u64) >> depth != 0
            {
                return Err("expected three disjoint 8-bit RGB masks".into());
            }
            used |= mask;
        }
        if root == 0 || xy[0] >= width || xy[1] >= height {
            return Err("coordinate is outside the Xvfb root window".into());
        }
        Ok(Self {
            display,
            root,
            xy,
            masks,
        })
    }

    fn rgb(&self) -> Result<[u8; 3]> {
        // SAFETY: The connection and root window are live and xy was checked against
        // its dimensions. The request always allocates one pixel; XDestroyImage
        // releases that image after reading its only valid pixel, at (0, 0).
        let pixel = unsafe {
            let image = NonNull::new(XGetImage(
                self.display.0.as_ptr(),
                self.root,
                self.xy[0],
                self.xy[1],
                1,
                1,
                c_ulong::MAX,
                Z_PIXMAP,
            ))
            .ok_or("could not read the Xvfb marker pixel")?;
            let pixel = XGetPixel(image.as_ptr(), 0, 0);
            XDestroyImage(image.as_ptr());
            pixel
        };
        Ok(self
            .masks
            .map(|mask| ((pixel & mask) >> mask.trailing_zeros()) as u8))
    }
}

fn monotonic_ns() -> Result<u64> {
    let mut now = Timespec {
        seconds: 0,
        nanoseconds: 0,
    };
    // SAFETY: The pointer is writable for one Linux timespec, for this call only.
    if unsafe { clock_gettime(CLOCK_MONOTONIC, &mut now) } != 0 {
        return Err(io::Error::last_os_error().into());
    }
    let seconds = u64::try_from(now.seconds)?;
    let ns = u64::try_from(now.nanoseconds)?;
    seconds
        .checked_mul(1_000_000_000)
        .and_then(|value| value.checked_add(ns))
        .ok_or_else(|| "monotonic clock overflow".into())
}

fn coordinate(arg: Option<String>) -> Result<c_int> {
    let value = arg.ok_or("usage: xvfb_pixel X Y")?.parse::<c_int>()?;
    if !(0..=i16::MAX.into()).contains(&value) {
        return Err("coordinate is outside the X11 integer range".into());
    }
    Ok(value)
}

fn color(line: &[u8]) -> Result<[u8; 3]> {
    let line = line.strip_suffix(b"\n").unwrap_or(line);
    let line = line.strip_suffix(b"\r").unwrap_or(line);
    if line.len() != 6 || !line.iter().all(u8::is_ascii_hexdigit) {
        return Err("expected exactly six hexadecimal RGB digits".into());
    }
    let n = u32::from_str_radix(std::str::from_utf8(line)?, 16)?;
    let [_, r, g, b] = n.to_be_bytes();
    Ok([r, g, b])
}

fn run() -> Result<()> {
    if env::var("PILSNER_TEST_XVFB").as_deref() != Ok("1") {
        return Err("set PILSNER_TEST_XVFB=1 for a private Xvfb benchmark".into());
    }
    let mut args = env::args().skip(1);
    let xy = [coordinate(args.next())?, coordinate(args.next())?];
    if args.next().is_some() {
        return Err("usage: xvfb_pixel X Y".into());
    }
    let pixel = Pixel::open(&env::var("DISPLAY")?, xy)?;
    let mut input = io::stdin().lock();
    let mut output = io::stdout().lock();
    writeln!(output, "ready")?;
    output.flush()?;

    let mut line = Vec::with_capacity(8);
    loop {
        line.clear();
        if (&mut input).take(8).read_until(b'\n', &mut line)? == 0 {
            return Ok(());
        }
        let expected = color(&line)?;
        let deadline = Instant::now() + WAIT;
        // XGetImage is a blocking request to the private test server.
        loop {
            if Instant::now() >= deadline {
                return Err("Xvfb marker pixel did not match within four seconds".into());
            }
            if pixel.rgb()? == expected && Instant::now() < deadline {
                writeln!(output, "{}", monotonic_ns()?)?;
                output.flush()?;
                break;
            }
            let remaining = deadline.saturating_duration_since(Instant::now());
            thread::sleep(POLL.min(remaining));
        }
    }
}

fn main() -> ExitCode {
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("xvfb_pixel: {error}");
            ExitCode::FAILURE
        }
    }
}
