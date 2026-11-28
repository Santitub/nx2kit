//! Opus encoding for game voices, through the system's libopus (loaded at
//! run time, so nx2 runs without it until an Opus file is needed).
//!
//! The game's voices are CELT-only Opus: 20 ms frames of one channel at
//! 48 kHz, a pre-skip of 120 samples (the encoder's look-ahead in the
//! restricted low-delay mode) and about 48 kbit/s. Each packet is stored
//! with the encoder's final range, which libopus reports per packet.

use std::ffi::{c_int, c_void};

use anyhow::{bail, Context, Result};
use libloading::{Library, Symbol};
use nx2_formats::bwav_write::OpusChannel;

const APPLICATION_RESTRICTED_LOWDELAY: c_int = 2051;
const SET_BITRATE: c_int = 4002;
const SET_VBR: c_int = 4006;
const GET_LOOKAHEAD: c_int = 4027;
const GET_FINAL_RANGE: c_int = 4031;
/// Samples per frame: 20 ms at 48 kHz.
pub const FRAME: usize = 960;
pub const RATE: u32 = 48_000;
/// Bit rate of the game's voices (measured: 48 to 50 kbit/s of packets).
pub const BITRATE: i32 = 48_000;

type Create = unsafe extern "C" fn(i32, c_int, c_int, *mut c_int) -> *mut c_void;
type Encode = unsafe extern "C" fn(*mut c_void, *const i16, c_int, *mut u8, i32) -> i32;
type Ctl = unsafe extern "C" fn(*mut c_void, c_int, ...) -> c_int;
type Destroy = unsafe extern "C" fn(*mut c_void);

/// Names libopus goes by on each system.
const NAMES: &[&str] = if cfg!(windows) {
    &["opus.dll", "libopus-0.dll", "libopus.dll"]
} else if cfg!(target_os = "macos") {
    &[
        "libopus.0.dylib",
        "libopus.dylib",
        "/opt/homebrew/lib/libopus.dylib",
    ]
} else {
    &["libopus.so.0", "libopus.so"]
};

fn load() -> Result<Library> {
    for n in NAMES {
        // SAFETY: loading libopus runs no initialisers with requirements.
        if let Ok(lib) = unsafe { Library::new(n) } {
            return Ok(lib);
        }
    }
    bail!(
        "libopus not found (tried {}); install libopus",
        NAMES.join(", ")
    )
}

/// Whether libopus can be loaded.
pub fn available() -> bool {
    load().is_ok()
}

/// Encodes one channel of 48 kHz PCM like the game's voices.
pub fn encode(pcm: &[i16]) -> Result<OpusChannel> {
    let lib = load()?;
    // SAFETY: the symbols have the signatures of opus.h (libopus 1.x), the
    // encoder is used only between create and destroy, and every buffer
    // passed is as long as the length given with it.
    unsafe {
        let create: Symbol<Create> = lib.get(b"opus_encoder_create\0")?;
        let enc_fn: Symbol<Encode> = lib.get(b"opus_encode\0")?;
        let ctl: Symbol<Ctl> = lib.get(b"opus_encoder_ctl\0")?;
        let destroy: Symbol<Destroy> = lib.get(b"opus_encoder_destroy\0")?;
        let mut err: c_int = 0;
        let st = create(RATE as i32, 1, APPLICATION_RESTRICTED_LOWDELAY, &mut err);
        if st.is_null() || err != 0 {
            bail!("opus_encoder_create failed ({err})");
        }
        let run = || -> Result<OpusChannel> {
            if ctl(st, SET_BITRATE, BITRATE) != 0 || ctl(st, SET_VBR, 1 as c_int) != 0 {
                bail!("cannot set the Opus bit rate");
            }
            let mut lookahead: i32 = 0;
            if ctl(st, GET_LOOKAHEAD, &mut lookahead as *mut i32) != 0 {
                bail!("cannot read the Opus look-ahead");
            }
            // The decoder drops `pre_skip` samples, so the frames must
            // cover the look-ahead plus every sample.
            let frames = (pcm.len() + lookahead as usize).div_ceil(FRAME);
            let mut buf = vec![0i16; frames * FRAME];
            buf[..pcm.len()].copy_from_slice(pcm);
            let mut packets = Vec::with_capacity(frames);
            let mut out = vec![0u8; 1500];
            for f in buf.chunks_exact(FRAME) {
                let n = enc_fn(
                    st,
                    f.as_ptr(),
                    FRAME as c_int,
                    out.as_mut_ptr(),
                    out.len() as i32,
                );
                if n <= 0 {
                    bail!("opus_encode failed ({n})");
                }
                let mut range: u32 = 0;
                if ctl(st, GET_FINAL_RANGE, &mut range as *mut u32) != 0 {
                    bail!("cannot read the Opus final range");
                }
                packets.push((out[..n as usize].to_vec(), range));
            }
            Ok(OpusChannel {
                packets,
                pre_skip: u16::try_from(lookahead).context("Opus look-ahead")?,
            })
        };
        let r = run();
        destroy(st);
        r
    }
}
